use super::on::{self, test};
use super::{Asked, Cause, Part};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn busy(us: u64) {
    let began = Instant::now();
    while began.elapsed() < Duration::from_micros(us) {
        std::hint::spin_loop();
    }
}

/// Times have an upper bound only if the thread is not held up: `f` may be
/// tried again.
fn often(f: impl Fn()) {
    for _ in 0..29 {
        let hook = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&f));
        if hook.is_ok() {
            return;
        }
    }
    f();
}

fn at(parts: &[u64], part: Part) -> u64 {
    parts[part as usize]
}

/// The parts of a split flush are its whole time, each part its own (a part
/// within a part is not counted twice, what stands aside is not split), and
/// what another caller's job does meanwhile leaves the account as it was.
#[test]
fn the_parts_are_the_whole_time() {
    often(|| {
        let began = Instant::now();
        {
            let _flush = on::flush_if(true, Cause::Copy);
            assert_eq!(on::sampled(), Some(Cause::Copy));
            busy(300);
            {
                let asking = on::part(Part::Ask);
                busy(2000);
                {
                    let _changing = on::part(Part::Protect);
                    busy(1000);
                }
                busy(500);
                drop(asking);
            }
            {
                let _aside = on::aside(Part::Others);
                assert!(on::sampled().is_none(), "another's work is not split");
                // Another flush's span on this thread, and a part of its own.
                let span = on::span(Some(Cause::Copy));
                let _copying = on::part(Part::Copy);
                busy(1500);
                span.copied(1);
            }
            busy(200);
        }
        let wall = began.elapsed().as_nanos() as u64;
        let parts = test::FLUSHER.get();
        let sum: u64 = parts.iter().sum();
        assert!(sum <= wall + wall / 1000 && wall.saturating_sub(sum) < 200_000, "parts {sum} ns of {wall}: {parts:?}");
        let near = |part: Part, us: u64| {
            let ns = at(&parts, part);
            assert!((us * 990..us * 1000 + 2_000_000).contains(&ns), "{part:?}: {ns} ns of {us} us");
        };
        near(Part::Ask, 2500);
        near(Part::Protect, 1000);
        near(Part::Others, 1500);
        near(Part::Rest, 500);
        assert_eq!(at(&parts, Part::Copy), 0, "another's copy");
        assert!(on::sampled().is_none());
        // Without an account a part is nothing.
        let _nothing = on::part(Part::Copy);
        assert!(on::sampled().is_none());
    });
}

/// One flush in eight is split, and not the same ones of every eight.
#[test]
fn one_flush_in_eight_is_split() {
    let split: Vec<u64> = (0..8000).filter(|&n| on::picked(n)).collect();
    assert!((950..1050).contains(&split.len()), "{}", split.len());
    for of in 0..32 {
        let n = split.iter().filter(|n| *n % 32 == of).count();
        assert!((10..60).contains(&n), "of every 32 flushes number {of}: {n} of 250");
    }
}

/// A call that spreads work: what giving out the jobs took, the caller's jobs
/// and the wait for the last worker are its whole time; the wait is that for
/// the slow job on another thread; a job of another caller taken while
/// waiting is told apart.
#[test]
fn the_wait_for_the_last_worker_is_counted() {
    // Until a worker took the slow job (the caller may take it itself).
    let mut seen = false;
    for _ in 0..200 {
        let caller = std::thread::current().id();
        let elsewhere = Arc::new(AtomicBool::new(false));
        let began = Instant::now();
        let jobs: Vec<Box<dyn FnOnce() + Send>> = (0..2)
            .map(|i| {
                let elsewhere = elsewhere.clone();
                Box::new(move || {
                    // The second one is long on a worker.
                    if i == 1 && std::thread::current().id() != caller {
                        elsewhere.store(true, Ordering::Relaxed);
                        busy(4000);
                    } else {
                        busy(300);
                    }
                }) as Box<dyn FnOnce() + Send>
            })
            .collect();
        crate::shadow::wide_run(jobs);
        let wall = began.elapsed().as_nanos() as u64;
        let ([calls, n, own, wake, work, last, others, before], whole, class) = test::WIDE.get();
        assert_eq!((calls, n, class), (1, 2, 0));
        assert!(wake + work + before + last <= whole && whole - (wake + work + before + last) < 1000, "{wake} + {work} + {before} + {last} of {whole}");
        assert!(whole <= wall + wall / 1000 + 1000, "{whole} of {wall}");
        assert!(others <= last);
        if wall.saturating_sub(whole) > 3_000_000 {
            // Held up between the two readings.
            continue;
        }
        // (Other tests use the same workers.)
        if elsewhere.load(Ordering::Relaxed) && own == 1 && work < 2_000_000 && others == 0 {
            assert!(last > 1_500_000, "the last worker ran some 4 ms: {last} ns");
            seen = true;
            break;
        }
    }
    assert!(seen, "no worker ever took the slow job");
}

/// Jobs of another caller that a waiting caller takes are counted as such.
#[test]
fn another_callers_jobs_are_told_apart() {
    often(|| {
        let mut wide = on::Wide::begin(5);
        wide.given();
        wide.ran();
        wide.other(|| busy(2000));
        wide.waits();
        busy(1000);
        wide.done();
        let ([_, _, own, _, _, last, others, before], _, class) = test::WIDE.get();
        assert_eq!((own, class, before), (1, 2, 0));
        // (The two clocks differ by a little: a hundredth is room enough.)
        assert!((1_980_000..3_500_000).contains(&others), "{others}");
        assert!((2_970_000..6_000_000).contains(&last), "{last}");
        // One before an own job is not part of the wait behind it, and not of
        // the caller's own jobs.
        let mut wide = on::Wide::begin(4);
        wide.given();
        wide.other(|| busy(2000));
        busy(500);
        wide.ran();
        wide.other(|| busy(1000));
        wide.ran();
        wide.waits();
        wide.done();
        let ([_, _, own, wake, work, last, others, before], whole, class) = test::WIDE.get();
        assert_eq!((own, others, class), (2, 0, 1));
        assert!(last < 1_000_000, "{last}");
        assert!((2_970_000..4_500_000).contains(&before), "{before}");
        assert!((495_000..1_500_000).contains(&work), "{work}");
        assert!(whole.abs_diff(wake + work + before + last) < 1000, "{wake} + {work} + {before} + {last} of {whole}");
    });
}

/// What the submitting thread waits for is counted by whether a submission of
/// its is under way, a lock only where it was not free, and nothing of other
/// threads.
#[test]
fn its_waits_are_counted_in_submissions_and_outside_apart() {
    use super::Lane;
    let lane = |inside: bool, what: Lane| test::LANE.with(|l| l[usize::from(inside)][what as usize].get());
    let all = move || test::LANE.with(|l| l.iter().flatten().map(|n| n.get()).sum::<u64>());
    on::lane_ns(Lane::Card, 5);
    assert_eq!(all(), 0, "another thread's");
    let waits = move || {
        on::lane_ns(Lane::Flights, 1);
        on::inside(true);
        on::lane_ns(Lane::Flights, 10);
        on::inside(false);
        on::lane_ns(Lane::Flights, 100);
        assert_eq!((lane(true, Lane::Flights), lane(false, Lane::Flights)), (10, 101));
        // Free locks.
        on::inside(true);
        let before = all();
        let (free, shared) = (std::sync::Mutex::new(7), std::sync::RwLock::new(8));
        assert_eq!(*on::lock(&free, Lane::Copies), 7);
        assert_eq!(*on::read(&shared, Lane::Copies), 8);
        assert_eq!(*on::write(&shared, Lane::Copies), 8);
        assert_eq!(all(), before, "they were free");
        // Held ones, each on its own name.
        let held = Arc::new((std::sync::Mutex::new(0), std::sync::RwLock::new(0)));
        for (kind, name) in [Lane::Copies, Lane::Line, Lane::CardSteps, Lane::Jobs].into_iter().enumerate() {
            let (take, taken) = std::sync::mpsc::channel();
            let theirs = held.clone();
            let holder = std::thread::spawn(move || {
                let _guards = match kind {
                    2 => (None, None, Some(theirs.1.read().unwrap())),
                    1 => (None, Some(theirs.1.write().unwrap()), None),
                    _ => (Some(theirs.0.lock().unwrap()), None, None),
                };
                take.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(100));
            });
            taken.recv().unwrap();
            match kind {
                0 => drop(on::lock(&held.0, name)),
                1 => drop(on::read(&held.1, name)),
                2 => drop(on::write(&held.1, name)),
                // Of the kept threads' queue: told when it is clear that it is
                // not in the wait for the last worker.
                _ => {
                    let mut wide = on::Wide::begin(2);
                    drop(wide.queue(&held.0));
                    assert_eq!(lane(true, name), 0);
                    wide.given();
                    wide.done();
                }
            }
            holder.join().unwrap();
            // (The holder may sleep a little before the lock is asked for.)
            assert!(lane(true, name) > 1_000_000, "{name:?}: {}", lane(true, name));
            assert_eq!(lane(false, name), 0);
        }
        on::inside(false);
    };
    // (The submitting thread is known by its name.)
    std::thread::Builder::new().name("victory-submit".into()).spawn(waits).unwrap().join().unwrap();
}

/// A wait for a lock in a flush that is split is a lock's, and no other's.
#[test]
fn a_wait_for_a_lock_is_named_in_a_split_flush() {
    let held = Arc::new(std::sync::Mutex::new(0));
    let (take, taken) = std::sync::mpsc::channel();
    let theirs = held.clone();
    let holder = std::thread::spawn(move || {
        let _guard = theirs.lock().unwrap();
        take.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(100));
    });
    taken.recv().unwrap();
    {
        let _flush = on::flush_if(true, Cause::End);
        let _known = on::part(Part::Known);
        drop(on::lock(&held, super::Lane::Copies));
    }
    holder.join().unwrap();
    let parts = test::FLUSHER.get();
    assert!(at(&parts, Part::Lock) > 1_000_000, "{parts:?}");
}

/// The ticks' length is right whatever holds the thread up between a reading
/// of the clock and one of the counter, at the beginning, the end, or in the
/// middle.
#[test]
fn a_tick_is_measured_right_when_held_up() {
    const EACH: f64 = 0.2381;
    let tick = |ns: u64| (ns as f64 / EACH) as u64;
    for seed in 0..500u64 {
        let mut x = 0x9E37_79B9_7F4A_7C15u64.wrapping_mul(seed + 1);
        let mut now = 1_000_000_000u64;
        // (The first reading always: the old way went wrong there for good.)
        let mut first = true;
        let got = on::rate(|| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let hold = if std::mem::take(&mut first) || x.is_multiple_of(4) { 3_000_000 } else { 30 };
            let (a, b) = if x >> 32 & 1 == 0 { (hold, 30) } else { (30, hold) };
            let before = tick(now);
            now += a;
            let clock = now;
            now += b;
            (before, clock, tick(now))
        });
        assert!((got / EACH - 1.0).abs() < 0.005, "seed {seed}: {got} for {EACH}");
    }
}

/// Of this processor: the time of ticks is the clock's.
#[test]
fn ticks_are_the_clocks_time() {
    often(|| {
        let (began, tick) = (Instant::now(), on::tick_in_test());
        busy(20_000);
        let (ns, ticks) = (began.elapsed().as_nanos() as f64, (on::tick_in_test() - tick) as f64);
        let got = ticks * on::ns_a_tick_in_test();
        assert!((got / ns - 1.0).abs() < 0.001, "{got} for {ns}");
    });
}

/// What is split of a cause's flushes stands for that cause's alone: a front
/// flush that was not split takes nothing from the others' parts.
#[test]
fn a_cause_stands_for_its_own() {
    // Two front flushes of 10 ms (one split), thirty others of 0.1 ms (four
    // split), work of ours not split, nothing at the end.
    let all = [20.0, 3.0, 1.0, 0.0];
    let split = [10.0, 0.4, 0.0, 0.0];
    let times = on::scales(&all, &split);
    assert_eq!(times, [2.0, 3.0 / 0.4, 0.0, 0.0]);
    let sum: f64 = split.iter().zip(times).map(|(n, t)| n * t).sum();
    assert_eq!(sum, 23.0, "all but the cause of which none was split");
}

/// A round of the heaps' records has the age of its asking, by how it was
/// asked for: the first asking counts, and a round nobody asked for has none.
#[test]
fn a_round_has_the_age_of_its_asking() {
    // (Numbers no other test's rounds come to.)
    const R: u64 = 1 << 40;
    on::heaps_asked(R, Asked::Submit);
    busy(2000);
    on::heaps_asked(R, Asked::WaitGone);
    on::heaps_asked(R + 1, Asked::WaitGone);
    on::heaps_asked(R + 2, Asked::Prepare);
    let waited = |round| {
        let began = Instant::now();
        busy(500);
        on::heaps_waited(round, began, false);
        test::AGE.get()
    };
    let (how, age, waited_ns) = waited(R);
    assert_eq!(how, Asked::Submit as usize);
    assert!((2_000_000..1_000_000_000).contains(&age), "{age}");
    assert!((500_000..1_000_000_000).contains(&waited_ns), "{waited_ns}");
    assert_eq!(waited(R + 1).0, Asked::WaitGone as usize);
    assert_eq!(waited(R + 2).0, Asked::Prepare as usize);
    assert_eq!((waited(R + 3).0, waited(R + 3).1), (3, 0), "nobody asked for it");
}

/// The overlap of what a flush before a copy does with what is copied.
#[test]
fn a_copy_meets_what_overlaps_it() {
    let due = [(0x1000usize, 0x2000usize), (0x5000, 0x6000)];
    let met = |dst, src, len| {
        on::copy_met(due.iter().copied(), dst, src, len);
        test::MET.take()
    };
    assert_eq!(met(0x8000, 0x9000, 0x100), Some(false));
    assert_eq!(met(0x1f00, 0x9000, 0x100), Some(true), "its destination");
    assert_eq!(met(0x8000, 0x5fff, 1), Some(true), "its source");
    assert_eq!(met(0x2000, 0x6000, 0x100), Some(false), "they only touch");
    assert_eq!(met(0xf00, 0x9000, 0x100), Some(false));
    assert_eq!(met(0xf00, 0x9000, 0x101), Some(true));
}

/// The causes are counted each in its place.
#[test]
fn causes_have_places_of_their_own() {
    let counted = || test::CAUSES.with(|c| [0, 1, 2, 3].map(|i| c[i].get()));
    let before = counted();
    for (i, cause) in [Cause::Front, Cause::Copy, Cause::Run, Cause::End].into_iter().enumerate() {
        on::flushed(cause, 1, 1);
        let mut want = before;
        want.iter_mut().take(i + 1).for_each(|n| *n += 1);
        assert_eq!(counted(), want);
    }
    // The lines say something of it.
    let text = on::split_text(1.0);
    assert!(text.contains("flushes by what forced them") && text.contains("rounds of the heaps' records"), "{text}");
    assert!(on::line(1.0, 28_000, 14_000).contains("not running 14.0"));
}

/// What a clock reading, a part without an account and one with one cost.
#[test]
#[ignore = "benchmark"]
fn parts_cost() {
    const N: u32 = 1_000_000;
    let each = |name: &str, f: &dyn Fn()| {
        let began = Instant::now();
        (0..N).for_each(|_| f());
        println!("{name}: {:.1} ns", began.elapsed().as_nanos() as f64 / f64::from(N));
    };
    each("a clock reading", &|| {
        std::hint::black_box(Instant::now());
    });
    each("a reading of the processor's counter", &|| {
        std::hint::black_box(on::tick_in_test());
    });
    each("a part without an account", &|| drop(std::hint::black_box(on::part(Part::Copy))));
    let _flush = on::flush_if(true, Cause::Copy);
    each("a part of an account", &|| drop(std::hint::black_box(on::part(Part::Copy))));
}
