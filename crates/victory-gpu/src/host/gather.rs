//! One look through a submission's lists' steps instead of three
//! (`VICTORY_ONE_GATHER=1`, off by default, A/B-able in-run).
//!
//! Preparing a submission went through all its steps (20,000 a frame) for
//! what to ask the write watch about ([`super::ask_ranges`]), again for what
//! flights may write too ([`super::stale_spans`]), and again for what is
//! refreshed in front ([`super::Batch::front_spans_of`]). [`gather`] goes
//! through them once, ahead of the asking, and keeps per copy what each of
//! the three made of it.
//!
//! Why that is the same:
//! - The steps are the closed lists' and nothing changes them until the steps
//!   run, behind all three.
//! - Whether a copy is asked about ahead is read once for it, where each of
//!   its refreshes read it: it changes once in a copy's life (what watches its
//!   memory), and either answer is one the old look could have got.
//! - Whether shaders may be writing a copy is still looked at after the asking
//!   and again after each settle ([`Gathered::stale`]): a settle lands writes,
//!   and changes no step.
//! - The spans come in the orders they came in: those under flights by the
//!   copies' first refresh, those in front by their first refresh or write.
//!   The ranges to ask about came in a table's order, which is none; here they
//!   come by the copies' first refresh. (The asking sorts what it asks
//!   together, and of two ranges with one inside the other that it asks alone
//!   it asks both or the longer one, as they come.)

use super::{Batch, ByCopy, HostList, Step};
use std::sync::Arc;

type Shadow = crate::shadow::Shadow;
type Span = (Arc<Shadow>, usize, usize);

/// Whether the steps are gathered once.
pub(super) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_ONE_GATHER") {
        return on;
    }
    // Read here: one look through a submission's steps.
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| crate::switch::on("VICTORY_ONE_GATHER"))
}

/// What the steps say of one copy.
struct Copy {
    /// None if it is only written.
    shadow: Option<Arc<Shadow>>,
    /// Whether it is asked about ahead.
    asked: bool,
    /// What its refreshes cover.
    all: (usize, usize),
    /// What those before a part's first write by shaders cover, and the part
    /// that wrote it last.
    front: (usize, usize),
    given: u32,
}

/// What [`gather`] found.
#[derive(Default)]
pub(super) struct Gathered {
    /// By their first refresh or write.
    copies: Vec<Copy>,
    /// Places in `copies`, by their first refresh.
    refreshed: Vec<usize>,
    /// The textures to bring up to date in front.
    pub(super) due: Vec<Arc<crate::texture::Staging>>,
    /// The refreshes of copies asked about ahead, for the counters.
    #[cfg(feature = "diagnostics")]
    asked: Vec<(usize, usize)>,
}

/// Goes through the steps of `runs`, a new part of the submission beginning
/// at each of `parts`. `textures`: those due are noted in `batch` and
/// gathered too.
pub(super) fn gather(runs: &[&HostList], parts: &[usize], batch: &mut Batch, textures: bool) -> Gathered {
    let mut found = Gathered::default();
    thread_local! {
        /// [`super::kept`]: `places`, with its room.
        static PLACES: std::cell::Cell<ByCopy<usize>> = std::cell::Cell::default();
    }
    let mut places = super::kept(&PLACES);
    let mut part = 1;
    // (Most refreshes of a copy come several times on end.)
    let mut last = (0, usize::MAX);
    for (n, list) in runs.iter().enumerate() {
        if parts.contains(&n) {
            part += 1;
        }
        for step in &list.deferred().copies {
            match step {
                Step::Refresh(shadow, address, len) => {
                    let (from, to) = (*address, *address + *len);
                    let key = Arc::as_ptr(shadow) as usize;
                    let i = if last.0 == key { last.1 } else { place(&mut places, &mut found.copies, key) };
                    last = (key, i);
                    let copy = &mut found.copies[i];
                    if copy.shadow.is_none() {
                        copy.shadow = Some(shadow.clone());
                        copy.asked = shadow.asked_ahead();
                        found.refreshed.push(i);
                    }
                    copy.all = (copy.all.0.min(from), copy.all.1.max(to));
                    if copy.given != part {
                        copy.front = (copy.front.0.min(from), copy.front.1.max(to));
                    }
                    #[cfg(feature = "diagnostics")]
                    if copy.asked {
                        found.asked.push((from, to));
                    }
                }
                Step::GpuWrite(shadow, ..) => {
                    let key = Arc::as_ptr(shadow) as usize;
                    let i = if last.0 == key { last.1 } else { place(&mut places, &mut found.copies, key) };
                    last = (key, i);
                    found.copies[i].given = part;
                }
                Step::Texture(upload) if textures => {
                    if batch.texture_due(&upload.staging) {
                        found.due.push(upload.staging.clone());
                    }
                }
                _ => {}
            }
        }
    }
    super::keep(&PLACES, places, ByCopy::clear);
    found
}

/// Where the copy `key` is in `copies`, put there if it is not.
fn place(places: &mut ByCopy<usize>, copies: &mut Vec<Copy>, key: usize) -> usize {
    *places.entry(key).or_insert_with(|| {
        copies.push(Copy { shadow: None, asked: false, all: (usize::MAX, 0), front: (usize::MAX, 0), given: 0 });
        copies.len() - 1
    })
}

impl Gathered {
    /// As [`super::ask_ranges`] (its order aside).
    fn ask(&self) -> Vec<(usize, usize)> {
        self.refreshed.iter().map(|&i| &self.copies[i]).filter(|c| c.asked).map(|c| c.all).collect()
    }

    /// [`Gathered::ask`], and the refreshes it is of for the counters.
    pub(super) fn asked(&mut self) -> (Vec<(usize, usize)>, Vec<(usize, usize)>) {
        #[cfg(feature = "diagnostics")]
        let refreshed = std::mem::take(&mut self.asked);
        #[cfg(not(feature = "diagnostics"))]
        let refreshed = Vec::new();
        (self.ask(), refreshed)
    }

    /// As [`super::stale_spans`]: what shaders may be writing is looked at
    /// now.
    pub(super) fn stale(&self) -> Vec<Span> {
        self.refreshed
            .iter()
            .map(|&i| &self.copies[i])
            .filter_map(|c| c.shadow.as_ref().filter(|s| s.writes_pending()).map(|s| (s.clone(), c.all.0, c.all.1)))
            .collect()
    }

    /// As [`super::Batch::front_spans_of`].
    pub(super) fn front(self) -> Vec<Span> {
        self.copies
            .into_iter()
            .filter(|c| c.front.0 < c.front.1)
            .filter_map(|c| c.shadow.map(|shadow| (shadow, c.front.0, c.front.1)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n) as usize
        }
    }

    /// Copies of memory of their own that stays.
    fn copies(n: usize) -> Vec<(Arc<Shadow>, usize)> {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        const MEM_WRITE_WATCH: u32 = 0x20_0000;
        const LEN: usize = 0x4000;
        // SAFETY: plain memory of our own.
        let at = unsafe { VirtualAlloc(std::ptr::null(), n * 0x10000, MEM_RESERVE | MEM_COMMIT | MEM_WRITE_WATCH, PAGE_READWRITE) } as usize;
        assert!(at != 0);
        (0..n)
            .map(|i| {
                let at = at + i * 0x10000;
                crate::shadow::register(at, at as u64, LEN as u64);
                (crate::shadow::find(at as u64, 64).expect("a copy"), at)
            })
            .collect()
    }

    fn bare(spans: &[Span]) -> Vec<(u64, usize, usize)> {
        spans.iter().map(|s| (s.0.id(), s.1, s.2)).collect()
    }

    /// On random lists, with parts, writes of shaders, lists named twice,
    /// copies that are not asked about and copies shaders are writing: the one
    /// look gives what the three gave, and in their order.
    #[test]
    fn one_look_gives_what_three_gave() {
        let Some(host) = crate::host::host() else { return };
        let copies = copies(24);
        let mut random = Random(0x2545_F491_4F6C_DD1D);
        // Some that are not asked about ahead, as their memory is not watched.
        for (shadow, _) in copies.iter().step_by(7) {
            shadow.not_watched_in_test();
        }
        let mut textures = Vec::new();
        for _ in 0..4 {
            use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
            let desc = [3u32, 0, 0, 0, 64, 0, 64, 0x1_0001, 98, 1, 0, 0x105, 0, 0];
            let len = crate::resource::placed_bytes(&desc).unwrap() as usize;
            // SAFETY: memory of our own that stays.
            let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as u64;
            let texture = crate::resource::texture_at(at, &desc).unwrap();
            crate::texture::staging_in_test(texture, false);
            textures.push(texture);
        }
        let (mut spans, mut orders, mut dues) = (0, 0, 0);
        for round in 0..60 {
            let lists: Vec<HostList> = (0..1 + random.below(5))
                .map(|_| {
                    let list = host.new_list().unwrap();
                    for _ in 0..random.below(60) {
                        let (shadow, at) = &copies[random.below(copies.len() as u64)];
                        let (from, len) = (random.below(0x3f) * 0x100, 0x100 * (1 + random.below(4)));
                        match random.below(12) {
                            0 => list.deferred().copies.push(Step::GpuWrite(shadow.clone(), at + from, len)),
                            1 => list.defer_copy(*at as *mut u8, (*at + 0x8000) as *const u8, 16),
                            2 => {
                                let texture = textures[random.below(4)];
                                crate::texture::PICKING.set(Some(u64::MAX));
                                crate::texture::upload_from(&list, texture, 0);
                                crate::texture::PICKING.set(None);
                            }
                            // (Pushed as they are: the list would leave out a
                            // refresh it has.)
                            _ => list.deferred().copies.push(Step::Refresh(shadow.clone(), at + from, len)),
                        }
                    }
                    list
                })
                .collect();
            let mut runs: Vec<&HostList> = lists.iter().collect();
            if random.below(3) == 0 {
                runs.push(&lists[0]);
            }
            let parts: Vec<usize> = (1..runs.len()).filter(|_| random.below(2) == 0).collect();
            // Some shaders may be writing; more after the look (as an asking
            // may find).
            let pend = |random: &mut Random| {
                for (shadow, at) in &copies {
                    match random.below(3) {
                        0 => shadow.writing(*at, 0x1000),
                        1 => shadow.copy_back_done(&[(*at, *at + 0x1000)]),
                        _ => {}
                    }
                }
            };
            pend(&mut random);
            let (mut one, mut three) = (Batch::default(), Batch::default());
            let found = gather(&runs, &parts, &mut one, true);
            let (mut asked, refreshed) = crate::host::ask_ranges(&runs);
            let mut ask = found.ask();
            asked.sort_unstable();
            ask.sort_unstable();
            assert_eq!(ask, asked, "round {round}: asked about");
            #[cfg(feature = "diagnostics")]
            assert_eq!(found.asked, refreshed, "round {round}: the refreshes asked about");
            let _ = refreshed;
            pend(&mut random);
            for again in 0..2 {
                let stale = crate::host::stale_spans(&runs);
                assert_eq!(bare(&found.stale()), bare(&stale), "round {round}, {again}: under flights");
                // A settle.
                pend(&mut random);
            }
            let (front, due) = three.front_spans_of(&runs, &parts, true);
            let names = |due: &[Arc<crate::texture::Staging>]| due.iter().map(|d| Arc::as_ptr(d) as usize).collect::<Vec<_>>();
            assert_eq!(names(&found.due), names(&due), "round {round}: textures");
            dues += due.len();
            orders += usize::from(found.refreshed.windows(2).any(|w| w[0] > w[1]));
            assert_eq!(bare(&found.front()), bare(&front), "round {round}: in front");
            spans += front.len();
        }
        assert!(spans > 300 && dues > 20, "{spans} spans, {dues} textures: hardly anything looked at");
        assert!(orders > 0, "no copy was written before another's refresh and refreshed after it: the two orders were never two");
        for (shadow, at) in &copies {
            shadow.copy_back_done(&[(*at, *at + 0x1000)]);
        }
    }

    /// 23,000 steps of 1,500 copies in 60 lists: the three looks and the one.
    /// Run in release with `--ignored --nocapture looks_through_steps_cost`.
    #[test]
    #[ignore = "benchmark"]
    fn looks_through_steps_cost() {
        let Some(host) = crate::host::host() else { return };
        let copies = copies(1500);
        let mut random = Random(7);
        let lists: Vec<HostList> = (0..60)
            .map(|_| {
                let list = host.new_list().unwrap();
                let mut left = 383usize;
                while left > 0 {
                    let (shadow, at) = &copies[random.below(1500)];
                    if random.below(30) == 0 {
                        list.deferred().copies.push(Step::GpuWrite(shadow.clone(), *at, 256));
                        left -= 1;
                        continue;
                    }
                    // Several on end, as they come.
                    for k in 0..(1 + random.below(6)).min(left) {
                        list.deferred().copies.push(Step::Refresh(shadow.clone(), at + k * 256, 256));
                        left -= 1;
                    }
                }
                list
            })
            .collect();
        let runs: Vec<&HostList> = lists.iter().collect();
        let mut best = [u128::MAX; 4];
        for _ in 0..200 {
            let began = std::time::Instant::now();
            std::hint::black_box(crate::host::ask_ranges(&runs));
            let a = began.elapsed().as_nanos();
            std::hint::black_box(crate::host::stale_spans(&runs));
            let b = began.elapsed().as_nanos();
            std::hint::black_box(Batch::default().front_spans_of(&runs, &[20, 40], true).0);
            let c = began.elapsed().as_nanos();
            let began = std::time::Instant::now();
            let found = gather(&runs, &[20, 40], &mut Batch::default(), true);
            std::hint::black_box((found.ask(), found.stale()));
            std::hint::black_box(found.front());
            let d = began.elapsed().as_nanos();
            for (best, now) in best.iter_mut().zip([a, b - a, c - b, d]) {
                *best = now.min(*best);
            }
        }
        let [a, b, c, d] = best.map(|ns| ns as f64 / 1000.0);
        println!("23,000 steps: three looks {a:.0} + {b:.0} + {c:.0} = {:.0} us; one look {d:.0} us", a + b + c);
    }
}
