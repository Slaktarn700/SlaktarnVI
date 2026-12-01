use super::*;

/// Where the model's memory begins, and the sources its copies read.
const BASE: usize = 0x10_0000;
const SOURCES: usize = 0x90_0000;
const CELL: usize = 4;
const CELLS: usize = 16;

/// The numbers are xorshift's.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    fn one_in(&mut self, n: u64) -> bool {
        self.roll(n) == 0
    }

    /// A few cells.
    fn cells(&mut self) -> (usize, usize) {
        let at = self.roll(CELLS as u64) as usize;
        let n = [1, 1, 2, 2, 4][self.roll(5) as usize];
        // (Often the same places, as the title's buffers are.)
        if self.one_in(3) { (at, at + n.min(CELLS - at)) } else { (at & !3, (at & !3) + n) }
    }
}

/// Who wrote a cell last in the queue's order, as the model keeps it cell by
/// cell.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Other,
    /// Flight, put (numbers), and when it was prepared.
    Put(u64, u64, u64),
    /// Of the submission itself: where its list holds the cell.
    Own(u64, usize),
}

#[derive(Clone, Copy, Debug)]
enum Does {
    Put { to: (usize, usize), held: bool, source: usize },
    Shader((usize, usize)),
    Copy((usize, usize), usize),
    Run,
    Fill((usize, usize), usize),
}

/// What a flight does to title memory at its landing, by cell.
#[derive(Clone, Copy)]
struct Effect {
    value: u32,
    /// Title memory takes it at the landing.
    lands: bool,
    declared: bool,
}

struct InAir {
    number: u64,
    known: Option<Arc<Known>>,
    effects: [Option<Effect>; CELLS],
}

/// Mistakes of the code around the rules, which the model must find too.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Around {
    Right,
    /// Sends are taken after the bytes that go up.
    SendsLate,
    /// Landed flights are kept.
    KeepsLanded,
}

#[derive(Debug, Default)]
struct Found {
    wrong: Option<String>,
    answered: u64,
    refused: u64,
    fills: u64,
    whys: std::collections::BTreeMap<usize, u64>,
    differing: u64,
}

struct World {
    dice: Dice,
    around: Around,
    next: u32,
    moment: u64,
    title: [u32; CELLS],
    /// The moment of the title's last write there, if nothing of ours came
    /// after it.
    title_wrote: [Option<u64>; CELLS],
    there: [bool; CELLS],
    queue: [(By, u32); CELLS],
    line: Vec<InAir>,
    landing: Vec<InAir>,
    landed: Vec<Option<Arc<Known>>>,
    sends: Vec<Range>,
    gone: Vec<Range>,
    learned: [bool; CELLS],
    in_place: [bool; CELLS],
    bad: [bool; CELLS],
    number: u64,
    puts: u64,
    found: Found,
}

fn range(c: (usize, usize)) -> Range {
    (BASE + c.0 * CELL, BASE + c.1 * CELL)
}

fn cells_of(src: usize, len: usize) -> std::ops::Range<usize> {
    (src - BASE) / CELL..(src - BASE + len) / CELL
}

fn bytes_of(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

impl World {
    fn new(seed: u64, around: Around) -> World {
        let mut w = World {
            dice: Dice(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1),
            around,
            next: 0,
            moment: 0,
            title: [0; CELLS],
            title_wrote: [None; CELLS],
            there: [true; CELLS],
            queue: [(By::Other, 0); CELLS],
            line: Vec::new(),
            landing: Vec::new(),
            landed: Vec::new(),
            sends: Vec::new(),
            gone: Vec::new(),
            learned: [false; CELLS],
            in_place: [false; CELLS],
            bad: [false; CELLS],
            number: 0,
            puts: 0,
            found: Found::default(),
        };
        for c in 0..CELLS {
            w.learned[c] = w.dice.one_in(2);
            w.in_place[c] = w.dice.one_in(40);
            w.bad[c] = w.dice.one_in(40);
        }
        w
    }

    fn value(&mut self) -> u32 {
        self.next += 1;
        self.next
    }

    fn wrong(&mut self, what: String) {
        self.found.wrong.get_or_insert(what);
    }

    fn title_writes(&mut self, cells: (usize, usize)) {
        self.moment += 1;
        for c in cells.0..cells.1 {
            self.title[c] = self.value();
            self.title_wrote[c] = Some(self.moment);
        }
    }

    /// A refresh finds what is in title memory at `cells` and sends it up:
    /// the next send takes it.
    fn mark_send(&mut self, cells: (usize, usize)) {
        self.sends.push(range(cells));
    }

    /// The send is in front of the submission's lists: the model's card takes
    /// it.
    fn send(&mut self, r: Range) {
        for c in (r.0 - BASE) / CELL..(r.1 - BASE) / CELL {
            self.queue[c] = (By::Other, self.title[c]);
        }
    }

    /// Unmapped, and mapped anew with other bytes (or not).
    fn goes(&mut self, cells: (usize, usize)) {
        self.moment += 1;
        if self.dice.one_in(3) {
            // Mapped anew over the same bytes: nothing in them tells.
            for c in cells.0..cells.1 {
                self.queue[c] = (By::Other, self.title[c]);
            }
            self.gone.push(range(cells));
            return;
        }
        let back = self.dice.one_in(2);
        for c in cells.0..cells.1 {
            self.there[c] = back;
            self.title[c] = self.value();
            // (What it holds now is nobody's bytes.)
            self.title_wrote[c] = Some(self.moment);
            self.queue[c] = (By::Other, self.title[c]);
        }
        self.gone.push(range(cells));
    }

    fn declared(&self, c: usize) -> bool {
        self.line.iter().chain(&self.landing).any(|f| f.effects[c].is_some_and(|e| e.declared))
    }

    fn air(&self) -> Vec<Range> {
        let mut air = Vec::new();
        join_ranges(&mut air, (0..CELLS).filter(|&c| self.declared(c)).map(|c| range((c, c + 1))));
        air
    }

    /// Some of the flights being landed have put part of theirs in.
    fn half_land(&mut self) {
        for i in 0..self.landing.len() {
            for c in 0..CELLS {
                if let Some(e) = self.landing[i].effects[c]
                    && e.lands
                    && self.dice.one_in(2)
                {
                    self.title[c] = e.value;
                    self.title_wrote[c] = None;
                }
            }
        }
    }

    fn land(&mut self) {
        for i in 0..self.landing.len() {
            for c in 0..CELLS {
                if let Some(e) = self.landing[i].effects[c]
                    && e.lands
                {
                    self.title[c] = e.value;
                    self.title_wrote[c] = None;
                }
            }
        }
        let known: Vec<_> = self.landing.iter().map(|f| f.known.clone()).collect();
        let later: Vec<_> = self.line.iter().filter_map(|f| f.known.clone()).collect();
        // What a later flight puts may have been fetched with theirs.
        for i in 0..self.line.len() {
            for c in 0..CELLS {
                if let Some(e) = self.line[i].effects[c]
                    && e.lands
                    && self.line[i].known.is_some()
                    && self.landing.iter().any(|f| f.effects[c].is_some_and(|e| e.lands))
                    && self.dice.one_in(4)
                {
                    self.title[c] = e.value;
                    self.title_wrote[c] = None;
                }
            }
        }
        let (title, there) = (self.title, self.there);
        let read = |at: usize, to: &mut [u8]| {
            let cells = cells_of(at, to.len());
            to.copy_from_slice(&bytes_of(&title[cells.clone()]));
            there[cells].iter().all(|&t| t)
        };
        let gone = self.gone.clone();
        for (put, at) in differing(&known, &later, &gone, &read) {
            self.found.differing += 1;
            let c = (put.dst - BASE + at) / CELL;
            if self.title_wrote[c].is_none() {
                self.wrong(format!("at its landing {put:?} differs at cell {c}, and nobody wrote there"));
            }
        }
        let numbers: Vec<u64> = self.landing.iter().map(|f| f.number).collect();
        for c in 0..CELLS {
            if let By::Put(flight, ..) = self.queue[c].0
                && numbers.contains(&flight)
            {
                self.queue[c].0 = By::Other;
            }
        }
        self.landed.extend(self.landing.drain(..).map(|f| f.known));
    }

    fn land_some(&mut self) {
        if !self.landing.is_empty() {
            if self.dice.one_in(2) {
                self.half_land();
            } else {
                self.land();
            }
        } else if !self.line.is_empty() {
            let n = 1 + self.dice.roll(self.line.len() as u64) as usize;
            self.landing = self.line.drain(..n).collect();
        }
    }

    fn lists(&mut self) -> (Vec<Vec<Does>>, Vec<usize>) {
        let n = 1 + self.dice.roll(3) as usize;
        let mut lists = Vec::new();
        for _ in 0..n {
            let steps = self.dice.roll(5);
            let mut list = Vec::new();
            for _ in 0..steps {
                let cells = self.dice.cells();
                let source = SOURCES + if self.dice.one_in(40) { 0x1000 } else { 0 };
                list.push(match self.dice.roll(20) {
                    0..7 => Does::Put { to: cells, held: !self.dice.one_in(8), source },
                    7 => Does::Shader(cells),
                    8 => Does::Copy(cells, source),
                    9 if self.dice.one_in(3) => Does::Run,
                    _ if self.dice.one_in(60) => Does::Fill((cells.0, cells.0), 0),
                    _ => Does::Fill(cells, (cells.1 - cells.0) * CELL),
                });
            }
            lists.push(list);
        }
        let mut order: Vec<usize> = (0..n).collect();
        if self.dice.one_in(8) {
            let again = self.dice.roll(n as u64) as usize;
            order.push(again);
        }
        (lists, order)
    }

    fn submit(&mut self) {
        let (lists, order) = self.lists();
        let twice = |l: usize| order.iter().filter(|&&o| o == l).count() > 1;
        // Where a list holds what its copies took.
        let scratch = |l: usize, i: usize| 0x50_0000 + l * 0x10000 + i * 0x100;
        let runs: Vec<Run> = order
            .iter()
            .map(|&l| {
                let steps = lists[l].iter().enumerate().map(|(i, d)| {
                    let view = match *d {
                        Does::Put { to, held, source } => {
                            View::Put { dst: range(to).0, src: source, len: (to.1 - to.0) * CELL, from: held.then(|| scratch(l, i)) }
                        }
                        Does::Shader(c) => View::Shader { at: range(c).0, len: (c.1 - c.0) * CELL },
                        Does::Copy(c, source) => View::Copy { dst: range(c).0, src: source, len: (c.1 - c.0) * CELL },
                        Does::Run => View::Run,
                        Does::Fill(c, len) => View::Fill { dst: 0, src: range(c).0, len },
                    };
                    (i, view)
                });
                Run { list: l, twice: twice(l), steps: steps.collect() }
            })
            .collect();
        // The decision.
        let mut flights: Vec<Option<Arc<Known>>> = Vec::new();
        if self.around == Around::KeepsLanded {
            flights.extend(self.landed.clone());
        }
        flights.extend(self.landing.iter().map(|f| f.known.clone()));
        flights.extend(self.line.iter().map(|f| f.known.clone()));
        let mut ahead = Standing::default();
        for known in &flights {
            ahead.flight(known.as_deref());
        }
        ahead.told(&self.sends, &self.gone);
        let (title, there, learned, in_place, bad) = (self.title, self.there, self.learned, self.in_place, self.bad);
        let any = |set: &[bool; CELLS], src: usize, len: usize| {
            if len == 0 { set[((src - BASE) / CELL).min(CELLS - 1)] } else { set[cells_of(src, len)].iter().any(|&x| x) }
        };
        let is_learned = |src: usize, len: usize| if src >= SOURCES { src > SOURCES } else { any(&learned, src, len) };
        let env = Env {
            learned: &is_learned,
            source: &is_learned,
            read: &|src, to| {
                let cells = cells_of(src, to.len());
                to.copy_from_slice(&bytes_of(&title[cells.clone()]));
                there[cells].iter().all(|&t| t)
            },
            in_place: &|src, len| any(&in_place, src, len),
            bad: &|src, len| any(&bad, src, len),
        };
        let mut forwards = match decide(ahead, &runs, &env) {
            Ok(forwards) => forwards,
            Err(refused) => {
                *self.found.whys.entry(refused.why as usize).or_default() += 1;
                self.found.refused += 1;
                Vec::new()
            }
        };
        // What the queue's order gives each fill, cell by cell.
        let mut queue = self.queue;
        let mut fills = 0;
        let (mut own, answered) = (0u64, !forwards.is_empty());
        for run in &runs {
            for &(i, _) in &run.steps {
                match lists[run.list][i] {
                    Does::Put { to, held, source } => {
                        own += 1;
                        for c in to.0..to.1 {
                            let at = scratch(run.list, i) + (c - to.0) * CELL;
                            queue[c].0 = if held && !run.twice { By::Own(own, at) } else { By::Other };
                        }
                        if answered && held && is_learned(source, 4) {
                            self.wrong("a source on a learned page is taken early".into());
                        }
                    }
                    Does::Shader(c) => (c.0..c.1).for_each(|c| queue[c].0 = By::Other),
                    Does::Copy(c, source) => {
                        (c.0..c.1).for_each(|c| queue[c].0 = By::Other);
                        if answered && is_learned(source, 4) {
                            self.wrong("a copy's source on a learned page is read early".into());
                        }
                    }
                    Does::Run => queue.iter_mut().for_each(|q| q.0 = By::Other),
                    Does::Fill(cells, len) => {
                        let src = range(cells).0;
                        if !is_learned(src, len) {
                            continue;
                        }
                        fills += 1;
                        let Some(f) = forwards.iter().find(|f| f.step == (run.list, i)) else { continue };
                        if let Some(why) = self.unlike(&queue, run.twice, cells, len, f, &in_place, &bad) {
                            self.wrong(why);
                        }
                    }
                }
            }
        }
        if answered && forwards.len() != fills {
            self.wrong(format!("{} of {fills} fills on learned pages are answered", forwards.len()));
        }
        self.found.answered += u64::from(answered);
        self.found.fills += forwards.len() as u64;
        // A landing between the decision and the prepare, and what the title
        // writes when it is told.
        if answered && self.dice.one_in(4) {
            if self.landing.is_empty() && !self.line.is_empty() {
                let n = 1 + self.dice.roll(self.line.len() as u64) as usize;
                self.landing = self.line.drain(..n).collect();
            }
            let lands = self.landing.iter().map(|f| f.number).collect::<Vec<_>>();
            let ours: Vec<u64> = forwards
                .iter()
                .filter_map(|f| match (&f.from, queue_of(&self.queue, f)) {
                    (Source::Air(_), Some(By::Put(flight, ..))) => Some(flight),
                    _ => None,
                })
                .collect();
            self.land();
            let still = still(&forwards, &self.air());
            for f in &forwards {
                let Source::Air(_) = f.from else { continue };
                if still.contains_key(&f.step) && ours.iter().all(|n| lands.contains(n)) {
                    self.wrong("a landed flight's bytes are taken".into());
                }
                if !still.contains_key(&f.step) && !ours.iter().any(|n| lands.contains(n)) {
                    self.wrong("a flight in the air is taken for landed".into());
                }
            }
            forwards.retain(|f| still.contains_key(&f.step));
        }
        self.prepare(&lists, &order);
    }

    /// What is wrong with `f`, if anything.
    #[allow(clippy::too_many_arguments)]
    fn unlike(&self, queue: &[(By, u32); CELLS], twice: bool, cells: (usize, usize), len: usize, f: &Forward, in_place: &[bool; CELLS], bad: &[bool; CELLS]) -> Option<String> {
        if twice || len == 0 {
            return Some(format!("a fill of {len} bytes, its list named twice: {twice}"));
        }
        if (cells.0..cells.1).any(|c| in_place[c] || bad[c]) {
            return Some("memory in place, or found bad".into());
        }
        if (cells.0..cells.1).any(|c| !self.there[c]) {
            return Some("memory not there".into());
        }
        let by = queue[cells.0].0;
        match (&f.from, by) {
            (Source::Own(at), By::Own(put, first)) => {
                let all = (cells.0..cells.1).all(|c| queue[c].0 == By::Own(put, first + (c - cells.0) * CELL));
                (!all || *at != first).then(|| format!("out of its own list: {f:?}"))
            }
            (Source::Air(_), By::Put(flight, put, prepared)) => {
                let values: Vec<u32> = (cells.0..cells.1).map(|c| queue[c].1).collect();
                if (cells.0..cells.1).any(|c| !matches!(queue[c].0, By::Put(a, b, _) if (a, b) == (flight, put))) {
                    return Some(format!("not put whole by one copy: {f:?}"));
                }
                if let Source::Air(p) = &f.from
                    && p.of(f.src, f.len) != Some(&bytes_of(&values))
                {
                    return Some(format!("other bytes than the card's: {f:?}"));
                }
                if (cells.0..cells.1).any(|c| self.title_wrote[c].is_some_and(|at| at > prepared)) {
                    return Some(format!("the title wrote there since: {f:?}"));
                }
                None
            }
            (_, by) => Some(format!("{f:?}, but there last: {by:?}")),
        }
    }

    fn prepare(&mut self, lists: &[Vec<Does>], order: &[usize]) {
        self.moment += 1;
        self.number += 1;
        let number = self.number;
        let twice = |l: usize| order.iter().filter(|&&o| o == l).count() > 1;
        let mut effects: [Option<Effect>; CELLS] = [None; CELLS];
        let mut steps: Vec<(By, (usize, usize), Vec<u32>)> = Vec::new();
        let mut events = Vec::new();
        let mut all = false;
        // A refresh in the prepare, and the bytes that go up with it.
        if self.dice.one_in(3) {
            let cells = self.dice.cells();
            if (cells.0..cells.1).all(|c| !self.declared(c) || self.title_wrote[c].is_some()) {
                self.mark_send(cells);
            }
        }
        for &l in order {
            for does in &lists[l] {
                match *does {
                    Does::Put { to, held, .. } => {
                        let values: Vec<u32> = (to.0..to.1).map(|_| self.value()).collect();
                        let free = (to.0..to.1).all(|c| !self.declared(c) && !effects[c].is_some_and(|e| e.lands));
                        if free {
                            for c in to.0..to.1 {
                                self.title[c] = values[c - to.0];
                                self.title_wrote[c] = None;
                            }
                        }
                        self.puts += 1;
                        self.moment += 1;
                        let then = bytes_of(&self.title[to.0..to.1]);
                        let keeps = held && !twice(l);
                        let (dst, len) = (range(to).0, (to.1 - to.0) * CELL);
                        let put = Put::new(dst, bytes_of(&values).into(), then.into(), free);
                        let by = if keeps { By::Put(number, self.puts, self.moment) } else { By::Other };
                        events.push(Ev::Put { dst, len, held: (held && (!twice(l) || !holds!(Twice))).then(|| Arc::new(put)) });
                        for c in to.0..to.1 {
                            effects[c] = Some(Effect { value: values[c - to.0], lands: !free || !keeps, declared: true });
                        }
                        steps.push((by, to, values));
                    }
                    Does::Shader(cells) => {
                        let values: Vec<u32> = (cells.0..cells.1).map(|_| self.value()).collect();
                        for c in cells.0..cells.1 {
                            effects[c] = Some(Effect { value: values[c - cells.0], lands: true, declared: true });
                        }
                        events.push(Ev::Shader { at: range(cells).0, len: (cells.1 - cells.0) * CELL });
                        steps.push((By::Other, cells, values));
                    }
                    Does::Copy(cells, _) => {
                        // (Only where no flight writes, its own ahead of it
                        // among them: the plan sees to that.)
                        if (cells.0..cells.1).any(|c| self.declared(c) || effects[c].is_some()) {
                            continue;
                        }
                        let values: Vec<u32> = (cells.0..cells.1).map(|_| self.value()).collect();
                        for c in cells.0..cells.1 {
                            self.title[c] = values[c - cells.0];
                            self.title_wrote[c] = None;
                        }
                        events.push(Ev::Copy { at: range(cells).0, len: (cells.1 - cells.0) * CELL });
                        steps.push((By::Other, cells, values));
                    }
                    Does::Run => {
                        all = true;
                        events.push(Ev::All);
                        let cells = (0, CELLS);
                        let values: Vec<u32> = (0..CELLS).map(|_| self.value()).collect();
                        steps.push((By::Other, cells, values));
                    }
                    Does::Fill(..) => {}
                }
            }
        }
        // Something written through a view picked on the card: where in the
        // flight is not known.
        let mut unordered = Vec::new();
        if self.dice.one_in(10) {
            let cells = self.dice.cells();
            unordered.push(range(cells));
            let values: Vec<u32> = (cells.0..cells.1).map(|_| self.value()).collect();
            for c in cells.0..cells.1 {
                effects[c] = Some(Effect { value: values[c - cells.0], lands: true, declared: true });
            }
            steps.push((By::Other, cells, values));
        }
        // Memory goes away while it is prepared.
        let went = self.dice.one_in(20).then(|| self.dice.cells());
        // What is sent: what was told, taken before the bytes are.
        let goes_up: Vec<Range>;
        let told;
        if self.around == Around::SendsLate {
            goes_up = self.sends.clone();
            if self.dice.one_in(4) {
                // Found between the two: it goes up with the next send.
                let cells = self.dice.cells();
                self.title_writes(cells);
                self.mark_send(cells);
            }
            told = std::mem::take(&mut self.sends);
        } else {
            told = std::mem::take(&mut self.sends);
            goes_up = told.clone();
        }
        let late: Vec<Range> = if self.around == Around::SendsLate { told[goes_up.len()..].to_vec() } else { Vec::new() };
        for r in goes_up {
            self.send(r);
        }
        for (by, cells, values) in steps {
            for c in cells.0..cells.1 {
                self.queue[c] = (by, values[c - cells.0]);
            }
        }
        if let Some(cells) = went {
            self.goes(cells);
        }
        let gone = std::mem::take(&mut self.gone);
        let known = Arc::new(reduce(events, told, &unordered, gone));
        // (Now and then one nobody looked at.)
        let unknown = self.dice.one_in(30);
        if unknown {
            for q in &mut self.queue {
                q.0 = By::Other;
            }
        }
        let _ = all;
        self.line.push(InAir { number, known: (!unknown).then_some(known), effects });
        for r in late {
            self.send(r);
        }
    }

    fn run(mut self) -> Found {
        for _ in 0..24 {
            match self.dice.roll(12) {
                0 => {
                    let cells = self.dice.cells();
                    self.title_writes(cells);
                }
                1 if self.dice.one_in(3) => {
                    let cells = self.dice.cells();
                    self.goes(cells);
                }
                1 => {
                    // Told with nothing to take it yet: it goes up with the next.
                    let cells = self.dice.cells();
                    self.mark_send(cells);
                    self.send(range(cells));
                }
                2 | 3 => self.land_some(),
                _ => self.submit(),
            }
            if self.found.wrong.is_some() {
                break;
            }
        }
        self.found
    }
}

fn queue_of(queue: &[(By, u32); CELLS], f: &Forward) -> Option<By> {
    queue.get((f.src - BASE) / CELL).map(|q| q.0)
}

fn play(cases: u64, around: Around) -> Found {
    let mut all = Found::default();
    for seed in 0..cases {
        let found = World::new(seed + 1, around).run();
        all.answered += found.answered;
        all.refused += found.refused;
        all.fills += found.fills;
        all.differing += found.differing;
        for (why, n) in found.whys {
            *all.whys.entry(why).or_default() += n;
        }
        if let Some(wrong) = found.wrong {
            all.wrong = Some(format!("case {seed}: {wrong}"));
            break;
        }
    }
    all
}

/// Every fill answered is what the queue's order leaves there, told cell by
/// cell by a model that knows nothing of ranges and records, over random
/// submissions, landings, title writes, sends and unmappings.
#[test]
fn answers_are_what_the_queue_leaves_there() {
    let found = play(20_000, Around::Right);
    println!("{found:?}");
    assert_eq!(found.wrong, None);
    assert!(found.answered > 5_000 && found.fills > 6_000, "too few to show anything: {found:?}");
    for (why, name) in Why::ALL {
        if why != Why::Plan {
            assert!(found.whys.contains_key(&(why as usize)), "never refused: {name}");
        }
    }
    assert!(found.differing > 100, "no title write in the air: {found:?}");
}

/// Each rule left out is found by the model above: the test sees it.
#[test]
fn each_rule_left_out_is_found() {
    use Rule::*;
    let rules = [
        Shader, Copy, Run, Unheld, Unordered, Sends, PendingSends, Gone, OwnGone, Cover, Newest, Twice, Title, Every, Sources, Unknown, InPlace, Bad,
        Empty, Landed, Later,
    ];
    let mut missed = Vec::new();
    for rule in rules {
        LEFT_OUT.set(Some(rule));
        let found = play(20_000, Around::Right);
        LEFT_OUT.set(None);
        println!("{rule:?} left out: {:?}", found.wrong);
        if found.wrong.is_none() {
            missed.push(rule);
        }
    }
    assert!(missed.is_empty(), "left out, and nothing found: {missed:?}");
}

/// So are the mistakes of the code around them.
#[test]
fn mistakes_around_the_rules_are_found() {
    for around in [Around::SendsLate, Around::KeepsLanded] {
        let found = play(20_000, around);
        println!("{around:?}: {:?}", found.wrong);
        assert!(found.wrong.is_some(), "{around:?}");
    }
}

fn put(dst: usize, fill: u8, len: usize) -> Arc<Put> {
    let bytes: Arc<[u8]> = vec![fill; len].into();
    Arc::new(Put::new(dst, bytes.clone(), bytes, true))
}

fn event(p: &Arc<Put>) -> Ev {
    Ev::Put { dst: p.dst, len: p.bytes.len(), held: Some(p.clone()) }
}

fn flight(events: Vec<Ev>) -> Known {
    reduce(events, Vec::new(), &[], Vec::new())
}

/// What a lone fill of `[src, src + len)` gets behind `known`, of title memory
/// `title`.
fn asks(ahead: Standing, steps: Vec<View>, title: &dyn Fn(usize) -> u8) -> Result<Vec<Forward>, Refused> {
    let env = Env {
        learned: &|src, _| src < 0x8000,
        source: &|src, _| src < 0x8000 || src == 0xA000,
        read: &|src, to| {
            to.iter_mut().enumerate().for_each(|(i, b)| *b = title(src + i));
            true
        },
        in_place: &|_, _| false,
        bad: &|_, _| false,
    };
    decide(ahead, &[Run { list: 1, twice: false, steps: steps.into_iter().enumerate().collect() }], &env)
}

fn behind(flights: &[Known]) -> Standing {
    let mut s = Standing::default();
    flights.iter().for_each(|k| s.flight(Some(k)));
    s
}

fn why(ahead: Standing, steps: Vec<View>) -> Option<Why> {
    asks(ahead, steps, &|_| 7).err().map(|r| r.why)
}

/// Every reason to keep the wait, by itself.
#[test]
fn what_keeps_the_wait_is_told_by_its_reason() {
    let fill = |src, len| View::Fill { dst: 0, src, len };
    let p = put(0x1000, 7, 0x40);
    let one = || vec![event(&p)];
    let lone = |k: Known| why(behind(&[k]), vec![fill(0x1000, 0x40)]);
    assert_eq!(lone(flight(one())), None);
    assert_eq!(lone(Known::default()), Some(Why::NoRecord));
    // A part, also where the rest of the record is untouched: all of it ends.
    for (at, len) in [(0x1000, 4), (0x103c, 4), (0x0f00, 0x1000), (0x103f, 1)] {
        let mut events = one();
        events.push(Ev::Shader { at, len });
        assert_eq!(lone(flight(events)), Some(Why::NoRecord), "in its own flight, {at:#x}");
        for known in [flight(vec![Ev::Shader { at, len }]), flight(vec![Ev::Copy { at, len }])] {
            assert_eq!(why(behind(&[flight(one()), known]), vec![fill(0x1010, 4)]), Some(Why::Written), "{at:#x}");
        }
        for (view, name) in [
            (View::Shader { at, len }, Why::Written),
            (View::Copy { dst: at, src: 0x9000, len }, Why::Written),
            (View::Put { dst: at, src: 0x9000, len, from: None }, Why::Unheld),
            (View::Run, Why::Run),
        ] {
            assert_eq!(why(behind(&[flight(one())]), vec![view, fill(0x1010, 4)]), Some(name), "{view:?} ahead");
            assert_eq!(why(behind(&[flight(one())]), vec![fill(0x1010, 4), view]), None, "{view:?} behind the fill");
        }
        let sends = reduce([], vec![(at, at + len)], &[], Vec::new());
        assert_eq!(why(behind(&[flight(one()), sends]), vec![fill(0x1010, 4)]), Some(Why::Sent));
        let gone = reduce([], Vec::new(), &[], vec![(at, at + len)]);
        assert_eq!(why(behind(&[flight(one()), gone]), vec![fill(0x1010, 4)]), Some(Why::Gone));
        let unordered = reduce([], Vec::new(), &[(at, at + len)], Vec::new());
        assert_eq!(why(behind(&[flight(one()), unordered]), vec![fill(0x1010, 4)]), Some(Why::Written));
        // In the flight itself: sends go ahead of its copies, the others not.
        assert_eq!(lone(reduce(one(), vec![(at, at + len)], &[], Vec::new())), None);
        assert_eq!(lone(reduce(one(), Vec::new(), &[(at, at + len)], Vec::new())), Some(Why::NoRecord));
        assert_eq!(lone(reduce(one(), Vec::new(), &[], vec![(at, at + len)])), Some(Why::NoRecord));
        // Told and taken by no flight yet.
        let told = |sends: &[Range], gone: &[Range]| {
            let mut s = behind(&[flight(one())]);
            s.told(sends, gone);
            why(s, vec![fill(0x1010, 4)])
        };
        assert_eq!(told(&[(at, at + len)], &[]), Some(Why::Sent));
        assert_eq!(told(&[], &[(at, at + len)]), Some(Why::Gone));
    }
    let mut s = behind(&[flight(one())]);
    s.flight(None);
    assert_eq!(why(s, vec![fill(0x1000, 4)]), Some(Why::Unknown));
    assert_eq!(why(behind(&[flight(one()), flight(vec![Ev::All])]), vec![fill(0x1000, 4)]), Some(Why::Run));
    let unheld = flight(vec![event(&p), Ev::Put { dst: 0x1000, len: 4, held: None }]);
    assert_eq!(lone(unheld), Some(Why::NoRecord));
    // Cover.
    assert_eq!(why(behind(&[flight(one())]), vec![fill(0x103c, 8)]), Some(Why::Partial));
    let two = flight(vec![event(&p), event(&put(0x1040, 7, 0x40))]);
    assert_eq!(why(behind(&[two]), vec![fill(0x1030, 0x20)]), Some(Why::TwoPuts));
    // The submission's own.
    assert_eq!(why(behind(&[flight(one())]), vec![fill(0x1000, 0)]), Some(Why::Empty));
    assert_eq!(why(behind(&[flight(one())]), vec![View::Copy { dst: 0x9000, src: 0x1000, len: 4 }, fill(0x1000, 4)]), Some(Why::Source));
    for src in [0x1000, 0xA000] {
        assert_eq!(why(behind(&[flight(one())]), vec![View::Read { src, len: 4 }, fill(0x1000, 4)]), Some(Why::Source), "{src:#x}");
    }
    assert_eq!(why(behind(&[flight(one())]), vec![View::Read { src: 0x9000, len: 4 }, fill(0x1000, 4)]), None);
    let takes = View::Put { dst: 0x9000, src: 0x1000, len: 4, from: Some(0x100) };
    assert_eq!(why(behind(&[flight(one())]), vec![fill(0x1000, 4), takes]), Some(Why::Source));
    // One fill with nothing to take (no flight writes it) keeps all waiting.
    assert_eq!(why(behind(&[flight(one())]), vec![fill(0x1000, 4), fill(0x3000, 4)]), Some(Why::NoRecord));
    let env = |in_place: bool, bad: bool, there: bool| {
        let env = Env { learned: &|_, _| true, source: &|_, _| true, read: &|_, to| { to.fill(7); there }, in_place: &|_, _| in_place, bad: &|_, _| bad };
        let run = |twice| Run { list: 1, twice, steps: vec![(0, fill(0x1000, 4))] };
        let of = |twice| decide(behind(&[flight(one())]), &[run(twice)], &env).err().map(|r| r.why);
        (of(false), of(true))
    };
    assert_eq!(env(false, false, true), (None, Some(Why::Twice)));
    assert_eq!(env(true, false, true).0, Some(Why::InPlace));
    assert_eq!(env(false, true, true).0, Some(Why::Bad));
    assert_eq!(env(false, false, false).0, Some(Why::NotThere));
    // Too long to keep, alone or with the others.
    let long = put(0x1000, 7, ONE + 4);
    assert!(flight(vec![event(&long)]).puts.is_empty());
    let many: Vec<Ev> = (0..20).map(|i| event(&put(0x10_0000 * i, 7, ONE))).collect();
    assert_eq!(flight(many).puts.len(), FLIGHT / ONE);
}

/// What title memory may hold where a fill takes a copy's bytes: what it held
/// at the copy's prepare, the copy's bytes, and, of one left to its landing,
/// those of the copy before it in another flight. Anything else (the title
/// wrote, a landing is half done) keeps the wait.
#[test]
fn title_memory_tells_who_wrote_there() {
    let fill = vec![View::Fill { dst: 0, src: 0x1004, len: 8 }];
    let bytes = |b: u8| -> Arc<[u8]> { vec![b; 0x40].into() };
    let held = |then: u8, free| flight(vec![event(&Arc::new(Put::new(0x1000, bytes(9), bytes(then), free)))]);
    let of = |flights: &[Known], title: &dyn Fn(usize) -> u8| asks(behind(flights), fill.clone(), title).err().map(|r| r.why);
    let wrote = Some(Why::TitleWrote);
    let older = || flight(vec![event(&put(0x1000, 7, 0x40))]);
    // Left to its landing.
    let left = || [older(), held(3, false)];
    for (title, why) in [(9, None), (3, None), (7, None), (5, wrote)] {
        assert_eq!(of(&left(), &|_| title), why, "{title}");
    }
    // Half of one and half of another, as while a landing puts them in.
    assert_eq!(of(&left(), &|at| if at < 0x1008 { 9 } else { 7 }), wrote);
    // Put into title memory at its prepare: the older bytes are the title's.
    let free = || [older(), held(9, true)];
    assert_eq!(of(&free(), &|_| 9), None);
    assert_eq!(of(&free(), &|_| 7), wrote);
    // The copy before it in its own flight was never in title memory.
    let twice = flight(vec![event(&put(0x1000, 7, 0x40)), event(&Arc::new(Put::new(0x1000, bytes(9), bytes(3), false)))]);
    assert_eq!(of(std::slice::from_ref(&twice), &|_| 7), wrote);
    // Of three in the air any may have landed, but not one behind which the
    // title's memory took bytes at a prepare, nor more than are looked at.
    let third = || flight(vec![event(&Arc::new(Put::new(0x1000, bytes(6), bytes(3), false)))]);
    for (title, why) in [(6, None), (3, None), (9, None), (7, None), (5, wrote)] {
        assert_eq!(of(&[older(), held(3, false), third()], &|_| title), why, "{title}");
    }
    assert_eq!(of(&[older(), held(9, true), third()], &|_| 9), None);
    assert_eq!(of(&[older(), held(9, true), third()], &|_| 7), wrote);
    let mut many = vec![older()];
    many.extend((0..OLDER - 1).map(|_| held(3, false)));
    many.push(third());
    assert_eq!(of(&many, &|_| 7), None);
    many.push(third());
    assert_eq!(of(&many, &|_| 7), wrote);
    // Nor one that a shader's flight stood behind.
    let shader = flight(vec![Ev::Shader { at: 0x1000, len: 0x40 }]);
    assert_eq!(of(&[older(), shader, held(3, false)], &|_| 7), wrote);
    let shader = || flight(vec![Ev::Shader { at: 0x1000, len: 0x40 }]);
    assert_eq!(of(&[older(), shader(), held(3, false), third()], &|_| 7), wrote);
    assert_eq!(of(&[older(), held(3, false), shader(), third()], &|_| 9), wrote);
}

/// At its landing title memory holds what a copy put, whether it was done
/// there at the prepare or left to the landing; what a later flight writes
/// over, or memory that went, is not looked at.
#[test]
fn a_landing_looks_at_every_copy_that_stands() {
    let bytes = |b: u8| -> Arc<[u8]> { vec![b; 0x40].into() };
    for free in [false, true] {
        let held = || Some(Arc::new(flight(vec![event(&Arc::new(Put::new(0x1000, bytes(9), bytes(3), free)))])));
        let found = |title: &dyn Fn(usize) -> u8, later: &[Arc<Known>], gone: &[Range]| -> Vec<usize> {
            let read = |at: usize, to: &mut [u8]| {
                to.iter_mut().enumerate().for_each(|(i, b)| *b = title(at + i));
                true
            };
            differing(&[held()], later, gone, &read).iter().map(|d| d.1).collect()
        };
        let one_off = |at: usize| if at == 0x1003 { 5 } else { 9 };
        assert_eq!(found(&|_| 9, &[], &[]), [0usize; 0]);
        assert_eq!(found(&one_off, &[], &[]), [3], "free: {free}");
        assert_eq!(found(&one_off, &[], &[(0x103f, 0x1040)]), [0usize; 0]);
        let shader = Arc::new(flight(vec![Ev::Shader { at: 0x1000, len: 1 }]));
        assert_eq!(found(&one_off, &[shader], &[]), [0usize; 0]);
        let elsewhere = Arc::new(flight(vec![Ev::Shader { at: 0x1040, len: 1 }]));
        assert_eq!(found(&one_off, &[elsewhere], &[]), [3]);
    }
}

/// Ahead of a copy of its own submission a fill takes the flight's bytes,
/// behind it that copy's.
#[test]
fn fills_around_a_copy_of_their_own_submission_take_each_its_bytes() {
    let fill = |src, len| View::Fill { dst: 0, src, len };
    let steps = vec![fill(0x1010, 4), View::Put { dst: 0x1000, src: 0x9000, len: 0x40, from: Some(0x5000) }, fill(0x1010, 4)];
    let got = asks(behind(&[flight(vec![event(&put(0x1000, 7, 0x40))])]), steps, &|_| 7).unwrap();
    assert!(matches!(&got[0].from, Source::Air(p) if got[0].bytes_at() == p.bytes.as_ptr() as usize + 0x10));
    assert!(matches!(got[1].from, Source::Own(0x5010)));
    assert_eq!(got[0].step, (1, 0));
    assert_eq!(got[1].step, (1, 2));
}

/// The bytes are the flight's own: what becomes of its list's upload memory
/// is nothing to them.
#[test]
fn the_bytes_outlive_the_upload_memory() {
    const LEN: usize = 1 << 16;
    let (Some(host), true) = (host(), place::on()) else {
        return; // no host GPU
    };
    let _watched = watched();
    let (title, start) = title_memory(4 * LEN);
    crate::shadow::register(0xc1c1, start as u64, LEN as u64);
    let shadow = crate::shadow::find(start as u64, 64).unwrap();
    let source = start + 2 * LEN;
    let at = |a: usize| a - start;
    let place = |dst: usize, src: usize, len: usize| {
        let list = host.new_list().unwrap();
        assert!(list.place_copy(dst, src, len));
        list.close();
        list
    };
    let prepare = |list: &HostList, free: bool| {
        let deferred = list.deferred();
        let placed = deferred.copies.iter().find_map(|s| if let Step::Placed(p) = s { Some(p) } else { None }).unwrap();
        let mut held = None;
        let put = placed.prepare(free, &mut held);
        (held, put, placed.held_at().unwrap())
    };
    title[at(source)..at(source) + 64].fill(0x11);
    title[0x100..0x140].fill(0x22);
    // Left to its landing: what is there stays, and is what it held then.
    let list = place(start + 0x100, source, 64);
    let (held, put, scratch) = prepare(&list, false);
    let held = held.expect("held");
    assert!(put.is_none() && !held.free);
    assert_eq!((&held.bytes[..], &held.then[..]), (&[0x11; 64][..], &[0x22; 64][..]));
    let forward = Forward { step: (0, 0), dst: 0, src: start + 0x110, len: 16, from: Source::Air(held.clone()), older: Vec::new() };
    // SAFETY: the list's upload memory, 64 bytes of it.
    unsafe { std::ptr::write_bytes(scratch as *mut u8, 0xDD, 64) };
    assert_eq!(forward.bytes(), [0x11; 16]);
    let at_scratch = scratch..scratch + 64;
    assert!(!at_scratch.contains(&forward.bytes_at()));
    // Done in title memory: that holds its bytes then.
    let (held, put, _) = prepare(&list, true);
    let held = held.expect("held");
    assert!(held.free && put.as_deref() == Some(&[0x11; 64][..]));
    assert_eq!((&held.bytes[..], &held.then[..]), (&[0x11; 64][..], &[0x11; 64][..]));
    assert!(title[0x100..0x140].iter().all(|&b| b == 0x11));
    // Not kept: too long, and with nothing asked for.
    let long = place(start, source, ONE);
    assert!(prepare(&long, false).0.is_some());
    drop(long);
    WATCHING.store(1, Ordering::Relaxed);
    assert!(prepare(&list, true).0.is_none() && prepare(&list, false).0.is_none());
    sent(std::iter::once((start, start + 4)));
    gone(start, LEN);
    assert_eq!(told(start, start + LEN), [], "off, nothing is kept");
    WATCHING.store(2, Ordering::Relaxed);
    // The unmapped part of a source reads as zeros, and zeros go to the card.
    // SAFETY: a page of our own memory; nothing reads it but the copy.
    assert!(unsafe {
        windows_sys::Win32::System::Memory::VirtualFree((source + 4096) as *mut _, 4096, windows_sys::Win32::System::Memory::MEM_DECOMMIT)
    } != 0);
    title[at(source) + 4096 - 32..at(source) + 4096].fill(0x33);
    let half = place(start + 0x200, source + 4096 - 32, 64);
    let held = prepare(&half, false).0.expect("held");
    assert!(held.bytes[..32].iter().all(|&b| b == 0x33) && held.bytes[32..].iter().all(|&b| b == 0));
    // A destination that is not all there: nothing held.
    let gap = place(start + 4096 - 32, source, 64);
    // SAFETY: as above; the copy's refresh was recorded, not done.
    assert!(unsafe {
        windows_sys::Win32::System::Memory::VirtualFree((start + 4096) as *mut _, 4096, windows_sys::Win32::System::Memory::MEM_DECOMMIT)
    } != 0);
    assert!(prepare(&gap, false).0.is_none() && prepare(&gap, true).0.is_none());
    drop((list, half, gap, shadow));
}

/// A flight's record is of its lists' steps, each list's copies by their place
/// in it; a list named twice holds nothing, nor does what is written at places
/// not known.
#[test]
fn a_flight_is_built_of_its_lists_steps() {
    const LEN: usize = 1 << 16;
    let (Some(host), true) = (host(), place::on()) else {
        return; // no host GPU
    };
    let _watched = watched();
    let (title, start) = title_memory(4 * LEN);
    crate::shadow::register(0xc2c2, start as u64, LEN as u64);
    let shadow = crate::shadow::find(start as u64, 64).unwrap();
    title[2 * LEN..2 * LEN + 64].fill(0x11);
    let copies = |to: usize| {
        let list = host.new_list().unwrap();
        assert!(list.place_copy(start + to, start + 2 * LEN, 64));
        list
    };
    let (a, b) = (copies(0x100), copies(0x200));
    // A shader behind the copy, in the second list.
    shadow.gpu_writes(&b, (start + 0x210) as u64, 4);
    let all = |order: &[&HostList]| {
        let mut batch = Batch::default();
        for list in order {
            list.run_deferred(&mut batch, &[], None, |_| false);
        }
        batch.held
    };
    let of = |order: &[&HostList], unordered: &[Range]| {
        let known = built(u64::MAX, order, all(order), vec![(start + 0x100, start + 0x200)], unordered);
        SENT.lock().unwrap().retain(|s| s.0 != u64::MAX);
        (known.puts.iter().map(|p| p.dst - start).collect::<Vec<_>>(), touches(&known.wrote, start + 0x100, start + 0x101), known.sends.clone())
    };
    let sends = vec![(start + 0x100, start + 0x200)];
    assert_eq!(of(&[&a, &b], &[]), (vec![0x100], true, sends.clone()), "the second's is written behind");
    assert_eq!(of(&[&a, &a], &[]).0, [0usize; 0], "named twice");
    assert_eq!(of(&[&a], &[(start + 0x13c, start + 0x140)]).0, [0usize; 0], "written somewhere in it");
    gone(start + 0x100, 1);
    assert_eq!(of(&[&a], &[]).0, [0usize; 0], "gone before it was sent");
    assert_eq!(of(&[&a], &[]).0, [0x100], "told once");
    a.close();
    b.close();
}

/// What a flight writes at places not known ends its own copies there, each
/// kind of it.
#[test]
fn writes_at_places_not_known_are_all_gathered() {
    const LEN: usize = 1 << 16;
    let Some(host) = host() else {
        return; // no host GPU
    };
    let (_, start) = title_memory(4 * LEN);
    crate::shadow::register(0xc3c3, start as u64, LEN as u64);
    let shadow = crate::shadow::find(start as u64, 64).unwrap();
    let list = host.new_list().unwrap();
    list.defer_write((start + 0x10) as *mut u8, crate::queue::Written::Value(1), 8);
    let (buffer, _) = host.upload_buffer(4096).unwrap();
    // Two rows of 16 bytes, 64 apart.
    list.defer_read_back(buffer, (start + 0x100) as *mut u8, [16, 2, 64]);
    let picked = crate::picked::Ranges { written: vec![(shadow.clone(), start + 0x400, 4)], looked: vec![(shadow, start + 0x500, 8)] };
    let mut all = unordered(&[&list], &picked);
    all.sort_unstable();
    let wanted = [(0x10, 0x18), (0x100, 0x150), (0x400, 0x404), (0x500, 0x508)];
    assert_eq!(all, wanted.map(|(a, b)| (start + a, start + b)));
    assert_eq!(unordered(&[], &Default::default()), []);
    list.close();
}

/// With a switch it cannot go with it is off, whatever was asked for; memory
/// read in place is seen as that.
#[test]
fn it_stays_off_where_it_must() {
    let _watched = watched();
    for asked in [Mode::Off, Mode::Shadow, Mode::On] {
        set_mode(Some(asked));
        let off = kept_off(&Others::now()).is_some();
        assert_eq!(mode(), if off { Mode::Off } else { asked });
    }
    WATCHING.store(1, Ordering::Relaxed);
    assert_eq!(mode(), Mode::Off, "not watching");
    WATCHING.store(2, Ordering::Relaxed);
    let (_, at) = title_memory(1 << 16);
    assert!(!in_place(at, 64));
}

/// Every way title memory goes is told of.
#[test]
fn memory_that_goes_is_told_of() {
    const BLOCK: usize = 64 << 10;
    let _watched = watched();
    let (_, at) = title_memory(4 * BLOCK);
    told(at, at + 4 * BLOCK);
    for tell in [crate::watch::title_memory_remapped, crate::watch::title_memory_unmapping, crate::watch::title_memory_freed] {
        tell(at + BLOCK, BLOCK);
        assert_eq!(told(at, at + 4 * BLOCK), [(false, (at + BLOCK, at + 2 * BLOCK))]);
    }
    crate::watch::title_memory_made_anew(at, BLOCK);
    assert_eq!(told(at, at + 4 * BLOCK), [(false, (at, at + BLOCK))]);
    // The whole allocation, and nothing behind it.
    crate::watch::title_memory_freed(at, 0);
    assert_eq!(told(at, at + 4 * BLOCK), [(false, (at, at + 4 * BLOCK))]);
    // Not an allocation's beginning: all from there on.
    crate::watch::title_memory_freed(at + BLOCK, 0);
    assert_eq!(told(at, at + 4 * BLOCK), [(false, (at + BLOCK, usize::MAX))]);
}

/// Threads that tell while another takes: nothing is lost, nobody stands.
#[test]
fn tellings_are_not_lost_and_hold_nobody_up() {
    let _watched = watched();
    // (A part of the address space nothing else uses.)
    const AT: usize = 1 << 60;
    let taken: Mutex<Vec<Range>> = Mutex::default();
    let stop = AtomicBool::new(false);
    let began = std::time::Instant::now();
    std::thread::scope(|s| {
        let tellers: Vec<_> = (0..4usize)
            .map(|t| {
                s.spawn(move || {
                    for i in 0..5_000usize {
                        sent(std::iter::once((AT + (t * 5_000 + i) * 8, AT + (t * 5_000 + i) * 8 + 4)));
                    }
                })
            })
            .collect();
        let taker = s.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                taken.lock().unwrap().extend(take_sends());
            }
            taken.lock().unwrap().extend(take_sends());
        });
        tellers.into_iter().for_each(|t| t.join().unwrap());
        stop.store(true, Ordering::Relaxed);
        taker.join().unwrap();
    });
    assert!(began.elapsed().as_secs() < 60);
    let mut taken = taken.into_inner().unwrap();
    taken.retain(|r| r.0 >= AT && r.0 < AT + 20_000 * 8);
    taken.sort_unstable();
    assert_eq!(taken.len(), 20_000);
}

/// Told thousands of times with nobody to take them, they end more than they
/// must, never less, and stay few.
#[test]
fn many_tellings_stay_few_and_end_no_less() {
    let mut all = Vec::new();
    for i in 0..200_000usize {
        add(&mut all, std::iter::once((i * 8, i * 8 + 4)));
    }
    assert!(all.len() <= 1 << 16);
    join_ranges(&mut all, []);
    assert!((0..200_000usize).all(|i| touches(&all, i * 8, i * 8 + 4)));
    // Places far apart stay apart, also where whole pages are not enough.
    for apart in [64usize, 1 << 14] {
        let mut all = Vec::new();
        for i in 0..100_000usize {
            add(&mut all, std::iter::once((i * apart, i * apart + 4)));
            add(&mut all, std::iter::once(((1 << 50) + i * apart, (1 << 50) + i * apart + 4)));
        }
        add(&mut all, std::iter::once(((1 << 60) + 1, usize::MAX)));
        assert!(all.len() <= (1 << 16) + 1);
        join_ranges(&mut all, []);
        for i in 0..100_000usize {
            assert!(touches(&all, i * apart, i * apart + 4) && touches(&all, (1 << 50) + i * apart, (1 << 50) + i * apart + 4));
        }
        assert!(!touches(&all, 1 << 40, (1 << 40) + (1 << 20)), "nothing there was told of");
        assert!(touches(&all, usize::MAX - 8, usize::MAX));
    }
}

#[test]
fn the_switch_is_off_unless_asked_for() {
    assert_eq!(parse(None), (Mode::Off, true));
    assert_eq!(parse(Some("0")), (Mode::Off, true));
    assert_eq!(parse(Some("1")), (Mode::On, true));
    assert_eq!(parse(Some("shadow")), (Mode::Shadow, true));
    for junk in ["", "2", "on", "Shadow", " 1"] {
        assert_eq!(parse(Some(junk)), (Mode::Off, false), "{junk:?}");
    }
    let good = Others { stage: 2, exact: true, learns: true, ..Others::default() };
    assert_eq!(kept_off(&good), None);
    let bad = [
        Others { stage: 0, ..good },
        Others { exact: false, ..good },
        Others { learns: false, ..good },
        Others { gate: true, ..good },
        Others { forward: true, ..good },
        Others { later: true, ..good },
        Others { own: true, ..good },
        Others { port_late: true, ..good },
        Others { copy_mode: true, ..good },
    ];
    assert!(bad.iter().all(|o| kept_off(o).is_some()));
}

/// What the decision costs a submission of 13,000 steps with 30 copies at
/// their place, 5 flights in the air (a measurement).
#[test]
#[ignore]
fn bench_a_long_submission() {
    let flights: Vec<Known> = (0..5usize)
        .map(|f| {
            let puts = (0..30usize).map(|i| event(&put(0x1000 + i * 0x1000, f as u8, 0x340)));
            let shaders = (0..300usize).map(|i| Ev::Shader { at: 0x100_0000 + i * 0x2000, len: 0x1000 });
            flight(puts.chain(shaders).collect())
        })
        .collect();
    let steps: Vec<(usize, View)> = (0..13_000usize)
        .map(|i| {
            let view = match i % 433 {
                0 => View::Put { dst: 0x1000 + i / 433 * 0x1000, src: 0x900_0000, len: 0x340, from: Some(0x5000) },
                n if n % 4 == 0 => View::Shader { at: 0x200_0000 + i * 0x100, len: 0x100 },
                _ => View::Fill { dst: 0, src: 0x300_0000 + i * 0x100, len: 0xf0 },
            };
            (i, view)
        })
        .collect();
    let runs = [Run { list: 1, twice: false, steps }];
    let env = Env { learned: &|src, _| src < 0x20_0000, source: &|_, _| false, read: &|_, _| true, in_place: &|_, _| false, bad: &|_, _| false };
    const N: u32 = 200;
    let began = std::time::Instant::now();
    for _ in 0..N {
        assert!(decide(behind(&flights), &runs, &env).is_ok());
    }
    let decided = began.elapsed() / N;
    let began = std::time::Instant::now();
    for _ in 0..N {
        let events = runs[0].steps.iter().filter_map(|&(_, v)| match v {
            View::Put { dst, len, .. } => Some(event(&put(dst, 1, len))),
            View::Shader { at, len } => Some(Ev::Shader { at, len }),
            _ => None,
        });
        std::hint::black_box(flight(events.collect()));
    }
    println!("decided in {decided:?}, reduced in {:?}", began.elapsed() / N);
    WATCHING.store(1, Ordering::Relaxed);
    let began = std::time::Instant::now();
    for i in 0..10_000_000usize {
        gone(std::hint::black_box(i), 1);
    }
    println!("told of with the switch off: {:?} each", began.elapsed() / 10_000_000);
    WATCHING.store(0, Ordering::Relaxed);
}

/// Title memory of our own (watched for writes, as the title's), and where it
/// starts; never freed.
fn title_memory(len: usize) -> (&'static mut [u8], usize) {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
    // SAFETY: memory of our own, never freed.
    let base = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT | 0x20_0000, PAGE_READWRITE) }.cast::<u8>();
    assert!(!base.is_null());
    // SAFETY: `len` bytes just committed.
    (unsafe { std::slice::from_raw_parts_mut(base, len) }, base as usize)
}

/// The whole way on the card: a submission in the air copies into a place at
/// its place, the next one's fills read it. Run with `VICTORY_RELAY=2
/// VICTORY_CARD_STEPS=2 cargo test -p victory-gpu --lib known:: -- --ignored
/// --test-threads=1`.
struct Rig {
    host: &'static Host,
    title: &'static mut [u8],
    start: usize,
    second: std::sync::Arc<crate::shadow::Shadow>,
    slow: (ID3D12Resource, ID3D12Resource),
    /// What the copies in the air stand behind until it is decided about the
    /// submission behind them (its hook: at [`card_steps::hook::At::Decided`]);
    /// without it the card is only held for a while.
    gate: Option<(ID3D12Fence, u64)>,
    /// What is done when that is decided, ahead of the opening of the gate or
    /// (false) behind it.
    also: Option<(bool, std::sync::Arc<dyn Fn() + Send + Sync>)>,
    kept: Vec<HostList>,
}

const HALF: usize = 2 << 20;
const PLACE: usize = HALF + 0x1_0000;
const SOURCE: usize = 0x1000;
/// What [`With::LateCopy`] copies.
const LATE: usize = 0x8000;
/// Work that holds the card some milliseconds behind the gate ([`Rig::round`]).
const HOLDS: usize = 24;

/// What a round left.
#[derive(Debug, PartialEq, Clone, Default)]
struct Round {
    /// The fills ahead of its own copy, behind it, and of the other place.
    read: [Vec<u8>; 3],
    place: Vec<u8>,
    waited: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum With {
    Nothing,
    /// The copy is left to its landing: a flight before it writes the place.
    Left,
    /// A shader of a flight in between writes it.
    Shader,
    /// A buffer copy of a submission in between writes part of it.
    Copy,
    /// The title writes there.
    Title,
    /// One more learned fill, which no flight writes.
    CpuOnly,
    Gone,
    /// Another buffer's fill, written late, and a late source.
    Late,
    /// Its list is named twice.
    Twice,
    /// Behind another copy of its own, which is left to its landing, a fill of
    /// its bytes that is on no learned page.
    Behind,
    /// Three copies in the air.
    Three,
    /// Title bytes sent behind it, in front of a submission in between.
    Sent,
    /// Title bytes sent behind it, which no submission took yet.
    Told,
    /// Title bytes told of while its own submission is prepared, those that
    /// go up in front of that one taken already.
    Taken,
    /// A buffer copy taken onto the card, what it writes refreshed through
    /// another host copy.
    Elsewhere,
    /// A buffer copy on the CPU, its source written late.
    LateCopy,
}

impl Rig {
    fn new(id: usize) -> Option<Rig> {
        let host = host()?;
        assert!(relay_exact() && card_steps::stage() == 2, "set VICTORY_RELAY=2 VICTORY_CARD_STEPS=2");
        let (title, start) = title_memory(HALF + (16 << 20));
        crate::shadow::register(id, start as u64, HALF as u64);
        crate::shadow::register(id + 1, (start + HALF) as u64, 16 << 20);
        // (Of the second, one more copy of a part.)
        crate::shadow::register(id + 2, (start + PLACE + 0xC000) as u64, 0x1000);
        crate::shadow::find(start as u64, 64)?;
        let second = crate::shadow::find((start + HALF) as u64, 64)?;
        assert!(second.carded(), "in the card's memory, as the title's heap");
        let slow = (host.uav_buffer(64 << 20)?, host.uav_buffer(64 << 20)?);
        // SAFETY: a fence of our own on the live device.
        let gate: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE) }.ok()?;
        Some(Rig { host, title, start, second, slow, gate: Some((gate, 0)), also: None, kept: Vec::new() })
    }

    /// Work that holds the card some milliseconds.
    fn holds_card(&self, list: &HostList, times: usize) {
        for _ in 0..times {
            // SAFETY: an open list; live buffers.
            unsafe { list.list.CopyBufferRegion(&self.slow.1, 0, &self.slow.0, 0, 64 << 20) };
        }
    }

    /// The card waits here until what comes back is dropped (or something has
    /// waited for it so long that it must not).
    fn shut(&mut self) -> Option<std::sync::mpsc::Sender<()>> {
        let (fence, value) = self.gate.as_mut()?;
        *value += 1;
        let (fence, value, (open, opened)) = (fence.clone(), *value, std::sync::mpsc::channel::<()>());
        // SAFETY: the live queue and fence.
        unsafe { self.host.queue.Wait(&fence, value) }.unwrap();
        std::thread::spawn(move || {
            let _ = opened.recv_timeout(std::time::Duration::from_secs(2));
            // SAFETY: a live fence.
            unsafe { fence.Signal(value) }.unwrap();
        });
        Some(open)
    }

    fn send(&self, list: HostList) -> u64 {
        list.close();
        self.host.execute_late(vec![crate::list::Detached::of(list)], vec![0]);
        STARTED.load(Ordering::Acquire)
    }

    fn fill(&mut self, at: usize, with: u8, len: usize) {
        self.title[at..at + len].fill(with);
    }

    /// A list that copies 64 bytes at its place.
    fn copies(&self, list: &HostList, from: usize) {
        assert!(list.place_copy(self.start + PLACE, self.start + from, 64), "done at its place");
    }

    /// One round; `number` tells its bytes from another's; `busy`: how long
    /// the card is held. `between` is called with the copy in the air.
    fn round(&mut self, number: u8, with: With, busy: usize, between: &mut dyn FnMut(&mut Rig)) -> Round {
        settle_now(WHY_SYNC);
        let (v0, v1, v2) = (number | 0x20, number | 0x40, number | 0x80);
        self.fill(SOURCE, v1, 64);
        self.fill(SOURCE + 0x800, v2, 64);
        self.fill(SOURCE + 0x1800, v0, 64);
        // The state before: what a flight before put.
        let ahead = matches!(with, With::Left | With::Three).then(|| self.shut()).flatten();
        let z = self.host.new_list().unwrap();
        self.copies(&z, SOURCE + 0x1800);
        self.send(z);
        if !matches!(with, With::Left | With::Three) {
            settle_now(WHY_SYNC);
        }
        let opens = ahead.or_else(|| self.shut());
        if with == With::Three {
            let a = self.host.new_list().unwrap();
            self.holds_card(&a, busy);
            self.copies(&a, SOURCE + 0x800);
            self.send(a);
        }
        let a = self.host.new_list().unwrap();
        self.holds_card(&a, busy);
        self.copies(&a, SOURCE);
        if matches!(with, With::Behind | With::Elsewhere) {
            assert!(a.place_copy(self.start + PLACE + 0x7000, self.start + SOURCE, 64));
        }
        self.holds_card(&a, busy);
        let place = self.start + PLACE;
        if with == With::Taken {
            card_steps::hook::set(Some(std::sync::Arc::new(move |at| {
                if at == card_steps::hook::At::SendsTaken {
                    sent(std::iter::once((place + 60, place + 64)));
                }
            })));
        }
        self.send(a);
        if with == With::Taken {
            card_steps::hook::set(None);
        }
        match with {
            With::Sent => {
                sent(std::iter::once((place + 60, place + 64)));
                self.send(self.host.new_list().unwrap());
                assert!(!pending().sends.iter().any(|&s| overlap(s, (place, place + 64))), "taken");
            }
            With::Told => sent(std::iter::once((place + 60, place + 64))),
            With::Shader => {
                let (bytes, data) = self.host.upload_buffer(4096).unwrap();
                // SAFETY: inside the mapping.
                unsafe { std::ptr::write_bytes(data, number | 0x10, 16) };
                let s = self.host.new_list().unwrap();
                self.second.refresh(&s, (self.start + PLACE) as u64, 64);
                self.second.gpu_writes(&s, (self.start + PLACE) as u64, 16);
                // SAFETY: an open list; live buffers.
                unsafe {
                    s.list.CopyBufferRegion(&self.second.buffer, self.second.offset((self.start + PLACE) as u64), &bytes, 0, 16);
                    s.list.ResourceBarrier(&[transition(&self.second.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
                }
                s.keep(&bytes);
                self.send(s);
            }
            With::Copy => {
                let s = self.host.new_list().unwrap();
                s.defer_copy((self.start + PLACE + 8) as *mut u8, (self.start + SOURCE + 0x1800) as *const u8, 8);
                self.send(s);
            }
            With::Title => self.fill(PLACE + 4, 0xEE, 8),
            With::Gone => gone(self.start + PLACE, 64),
            _ => {}
        }
        between(self);
        if let Some(open) = opens {
            // (Only the submission that follows: nothing else is sent.)
            let (also, open) = (self.also.take(), Mutex::new(Some(open)));
            card_steps::hook::set(Some(std::sync::Arc::new(move |at| {
                if at != card_steps::hook::At::Decided {
                    return;
                }
                if let Some((true, also)) = &also {
                    also();
                }
                drop(open.lock().unwrap_or_else(|e| e.into_inner()).take());
                if let Some((false, also)) = &also {
                    also();
                }
            })));
        }
        let waited = card_steps::waited();
        let b = self.host.new_list().unwrap();
        let (_staging, staged) = b.upload(self.host, 4096).unwrap();
        // SAFETY (all): inside the upload memory of 4096 bytes.
        let to = |n: usize| unsafe { staged.add(n * 512) };
        b.defer_fill(to(0), (self.start + PLACE) as *const u8, 64);
        if with == With::CpuOnly {
            card_steps::learn_page(self.start + PLACE + 0x9000);
            b.defer_fill(to(2), (self.start + PLACE + 0x9000) as *const u8, 64);
        }
        if with == With::Late {
            b.defer_fill(to(2), (self.start + PLACE + 0x5000) as *const u8, 64);
        }
        if with == With::Elsewhere {
            let to = self.start + PLACE + 0xC000;
            b.defer_copy(to as *mut u8, (self.start + PLACE + 0x7000) as *const u8, 16);
            self.second.refresh(&b, to as u64, 64);
        }
        if with == With::LateCopy {
            b.defer_copy((self.start + PLACE + 0xB000) as *mut u8, (self.start + LATE) as *const u8, 16);
        }
        if with == With::Behind {
            assert!(b.place_copy(self.start + PLACE + 0x7000, self.start + SOURCE + 0x800, 64));
            b.defer_fill(to(2), (self.start + PLACE + 0x7000) as *const u8, 64);
        }
        self.copies(&b, SOURCE + 0x800);
        b.defer_fill(to(1), (self.start + PLACE + 8) as *const u8, 32);
        self.holds_card(&b, busy);
        b.close();
        let order = if with == With::Twice { vec![0, 0] } else { vec![0] };
        self.host.execute_late(vec![crate::list::Detached::of(b)], order);
        let waited = card_steps::waited() - waited;
        if self.gate.is_some() {
            card_steps::hook::set(None);
        }
        if with == With::Late {
            self.fill(PLACE + 0x5000, 0xEE, 4);
            self.fill(SOURCE + 0x800, 0xEE, 4);
        }
        if with == With::LateCopy {
            self.fill(LATE + 12, 0xEE ^ number, 4);
        }
        settle_now(WHY_SYNC);
        assert_eq!(self.host.log_messages(), None);
        // SAFETY: as above; the submission has landed, its list is not used
        // again before the next round.
        let read = [(0, 64), (1, 32), (2, 64)].map(|(n, len)| unsafe { std::slice::from_raw_parts(to(n), len) }.to_vec());
        let read = if matches!(with, With::CpuOnly | With::Late | With::Behind) { read } else { [read[0].clone(), read[1].clone(), Vec::new()] };
        Round { read, place: self.title[PLACE..PLACE + 64].to_vec(), waited }
    }
}

fn counted(c: C) -> u64 {
    COUNTS[c as usize].load(Ordering::Relaxed)
}

fn fresh() {
    card_steps::forget_pages();
    BAD.lock().unwrap().clear();
    LATE_SOURCES.lock().unwrap().clear();
    *pending() = Pending::default();
}

/// Learned, as it would be before the first round that answers it.
fn rig(id: usize) -> Option<Rig> {
    let rig = Rig::new(id)?;
    fresh();
    card_steps::learn_page(rig.start + PLACE);
    Some(rig)
}

/// The fill ahead of the submission's own copy reads what the flight in the
/// air put, the one behind it what that copy put; the submission does not wait
/// for the flight (which is still in the air when it was sent), and everything
/// is as with the wait.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn fills_read_what_copies_in_the_air_put_without_a_wait() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7101) else { return };
    let mut nothing = |_: &mut Rig| {};
    for with in [With::Nothing, With::Left, With::Three] {
        for round in 0..4u8 {
            set_mode(Some(Mode::Off));
            let off = rig.round(round, with, HOLDS, &mut nothing);
            assert_eq!(off.waited, 1, "{with:?}: learned, so it waits");
            set_mode(Some(Mode::On));
            let (answered, differed) = (counted(C::Answered), counted(C::Differed));
            let on = rig.round(round, with, HOLDS, &mut nothing);
            assert_eq!((on.waited, counted(C::Answered) - answered), (0, 1), "{with:?}: answered");
            assert_eq!(on.read[0], [round | 0x40; 64], "{with:?}: the flight's");
            assert_eq!(on.read[1], [round | 0x80; 32], "{with:?}: its own");
            assert_eq!(on.place, [round | 0x80; 64]);
            assert_eq!(Round { waited: 1, ..on }, off, "{with:?}: as with the wait");
            assert_eq!(counted(C::Differed), differed, "the landings found what was put");
        }
    }
    fresh();
}

/// The flight lands at any moment of the next one's prepare.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn a_landing_beside_the_prepare_changes_nothing() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7201) else { return };
    rig.gate = None;
    set_mode(Some(Mode::On));
    let (answered, landed, meanwhile) = (counted(C::Answered), counted(C::Landed), counted(C::Meanwhile));
    for round in 0..200usize {
        let number = (round % 16) as u8;
        let with = if round % 2 == 0 { With::Nothing } else { With::Left };
        let mut waits = |_: &mut Rig| std::thread::sleep(std::time::Duration::from_micros((round as u64 * 37) % 3000));
        let on = rig.round(number, with, 1 + round % 3, &mut waits);
        assert_eq!(on.read[0], [number | 0x40; 64], "round {round}");
        assert_eq!(on.read[1], [number | 0x80; 32], "round {round}");
        assert_eq!(on.place, [number | 0x80; 64], "round {round}");
    }
    println!("{} of 200 answered, {} fills landed meanwhile", counted(C::Answered) - answered, counted(C::Landed) - landed);
    assert_eq!(counted(C::Meanwhile), meanwhile, "nothing was sent under an answer");
    assert!(counted(C::Answered) - answered > 20);
    assert!(!bad(rig.start + PLACE, 64), "no landing found anything else");
    fresh();
}

/// The flight lands between the decision and the prepare, and the title, told
/// of it, writes the place: the fill reads that, as after the wait.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn a_flight_that_landed_since_the_decision_is_read_from_title_memory() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7301) else { return };
    set_mode(Some(Mode::On));
    let place = rig.start + PLACE;
    let landed = counted(C::Landed);
    rig.also = Some((
        false,
        std::sync::Arc::new(move || {
            relay_wait(WHY_SYNC, |line| !line.settling && line.line.is_empty());
            // SAFETY: the test's own title memory.
            unsafe { std::ptr::write_bytes((place + 4) as *mut u8, 0xEE, 8) };
        }),
    ));
    let on = rig.round(1, With::Nothing, HOLDS, &mut |_| {});
    assert_eq!(counted(C::Landed) - landed, 1, "answered, and dropped");
    let mut wanted = vec![0x41u8; 64];
    wanted[4..12].fill(0xEE);
    assert_eq!(on.read[0], wanted);
    assert_eq!(on.read[1], [0x81; 32]);
    fresh();
}

/// The title writes the place between the decision and the prepare, the flight
/// still in the air: the flight is waited for after all, the fill reads what it
/// reads with the wait, and the place is not answered again. So it does where
/// memory went, and where no send tells of the write.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn a_title_write_under_an_answer_ends_its_place() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7801) else { return };
    set_mode(Some(Mode::On));
    let place = rig.start + PLACE;
    // The title writes and memory goes; it writes alone; memory goes alone,
    // where title memory holds not yet what was taken.
    for (case, goes) in [(0, true), (1, false), (2, true)] {
        let mut rounds = Vec::new();
        for mode in [Mode::Off, Mode::On] {
            fresh();
            card_steps::learn_page(place);
            set_mode(Some(mode));
            let (meanwhile, answered) = (counted(C::Meanwhile), counted(C::Answered));
            rig.also = Some((
                true,
                std::sync::Arc::new(move || {
                    if case < 2 {
                        // SAFETY: the test's own title memory.
                        unsafe { std::ptr::write_bytes((place + 4) as *mut u8, 0xEE, 8) };
                    }
                    if goes {
                        gone(place + 60, 4);
                    }
                }),
            ));
            rounds.push(rig.round(1, if case == 2 { With::Left } else { With::Nothing }, HOLDS, &mut |_| {}));
            let on = u64::from(mode == Mode::On);
            assert_eq!(counted(C::Answered) - answered, on, "{case}");
            assert_eq!(counted(C::Meanwhile) - meanwhile, on, "{case}");
            assert!(bad(place, 64) || on == 0, "{case}");
        }
        println!("{case}: {:?}", rounds[1]);
        assert_eq!((rounds[0].waited, rounds[1].waited), (1, 0), "{case}");
        assert_eq!((&rounds[0].read, &rounds[0].place), (&rounds[1].read, &rounds[1].place), "{case}");
        assert_eq!(rig.round(2, With::Nothing, HOLDS, &mut |_| {}).waited, 1, "not again");
    }
    fresh();
}

/// A buffer copy the title writes the source of after sending: its submissions
/// are not answered any more, others are, and the page is not learned (what
/// waited for it alone never did).
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn a_buffer_copy_written_late_is_not_read_early_again() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7901) else { return };
    set_mode(Some(Mode::On));
    let late = rig.start + LATE;
    assert_eq!(rig.round(1, With::LateCopy, HOLDS, &mut |_| {}).waited, 0);
    assert!(late_source(late, 16) && !late_source(late + PAGE, 16));
    assert!(!card_steps::is_learned(late));
    assert_eq!(rig.round(2, With::LateCopy, HOLDS, &mut |_| {}).waited, 1, "not read early again");
    assert_eq!(rig.round(3, With::Nothing, HOLDS, &mut |_| {}).waited, 0, "it alone");
    // Nothing is found where nothing was written.
    fresh();
    card_steps::learn_page(rig.start + PLACE);
    rig.fill(LATE, 0, 16);
    assert_eq!(rig.round(4, With::Nothing, HOLDS, &mut |_| {}).waited, 0);
    assert!(!late_source(late, 16));
    // The shadow counts it.
    set_mode(Some(Mode::Shadow));
    let would = WOULD_HOLD.lock().unwrap().contains(&(late / PAGE));
    assert!(!would);
    rig.round(5, With::LateCopy, HOLDS, &mut |_| {});
    assert!(WOULD_HOLD.lock().unwrap().contains(&(late / PAGE)) && !late_source(late, 16));
    fresh();
}

/// What is copied on the CPU is looked at again at the landing only up to so
/// much: more, and the submission waits.
#[test]
fn what_is_copied_early_is_counted() {
    let Some(host) = host() else {
        return; // no host GPU
    };
    let (_, start) = title_memory(64 << 10);
    let list = host.new_list().unwrap();
    for n in 0..3usize {
        list.defer_copy((start + 0x8000 + n * 64) as *mut u8, start as *const u8, 64);
    }
    list.defer_host_read(start, 100, || {});
    list.defer_host(|| {});
    let at = std::ptr::from_ref::<HostList>(&list) as usize;
    assert_eq!(card_steps::early_bytes(&[&list], &|_| false), 292);
    assert_eq!(card_steps::early_bytes(&[&list, &list], &|step| step == (at, 1)), 2 * 228);
    let mut kept = Vec::new();
    reads(&mut kept, Kind::Copy, start, 64);
    reads(&mut kept, Kind::Copy, start, 0);
    reads(&mut kept, Kind::Copy, 0x10, 64);
    assert_eq!(kept.len(), 1, "what is not there is not kept");
    list.close();
}

/// Looked at once more before it is sent: an answer stays where title memory
/// holds it, or what a copy told and nothing was sent or went.
#[test]
fn an_answer_is_undone_where_something_came_between() {
    let (title, at) = title_memory(4096);
    let _watched = watched();
    let bytes = |b: u8| -> Arc<[u8]> { vec![b; 64].into() };
    let older = vec![Arc::new(Put::new(at, bytes(7), bytes(7), true))];
    let put = Arc::new(Put::new(at, bytes(9), bytes(3), false));
    let air = Forward { step: (1, 1), dst: 0, src: at + 16, len: 32, from: Source::Air(put), older };
    let own = Forward { step: (1, 2), dst: 0, src: at + 16, len: 32, from: Source::Own(at), older: Vec::new() };
    let forwards = [air, own];
    let still = |in_air: bool| std::collections::HashMap::from_iter([((1, 2), 0)].into_iter().chain(in_air.then_some(((1, 1), 0))));
    let of = |in_air: bool, sends: &[Range]| undone(&forwards, &still(in_air), sends).iter().map(|u| (u.0.step, u.1)).collect::<Vec<_>>();
    let sent_there = [(at + 47, at + 48)];
    for (now, told, untold) in [(9, false, false), (3, true, false), (7, true, false), (5, true, true)] {
        title[..64].fill(now);
        assert_eq!(of(true, &sent_there), if told { vec![((1, 1), true)] } else { vec![] }, "{now}, sent");
        assert_eq!(of(true, &[(at, at + 16), (at + 48, at + 64)]), if untold { vec![((1, 1), false)] } else { vec![] }, "{now}");
        assert_eq!(of(false, &sent_there), [], "{now}: read from title memory already");
    }
    // What was told since the sends were taken.
    title[..64].fill(3);
    sent(std::iter::once((at + 16, at + 17)));
    assert_eq!(of(true, &[]), [((1, 1), true)]);
    take_sends();
    gone(at, 64);
    assert_eq!(of(true, &[]), [((1, 1), true)]);
    pending().gone.clear();
    // Half of two copies, as while a landing puts one in.
    title[..32].fill(9);
    assert_eq!(of(true, &[]), [((1, 1), false)]);
    assert_eq!(undone(&[], &still(true), &sent_there).len(), 0);
}

/// What a refresh in the same submission would send under an answer.
#[test]
fn a_refresh_that_would_send_under_an_answer_is_told() {
    let (title, at) = title_memory(4096);
    let bytes = |b: u8| -> Arc<[u8]> { vec![b; 64].into() };
    let put = Arc::new(Put::new(at, bytes(9), bytes(3), false));
    let f = Forward { step: (0, 0), dst: 0, src: at + 16, len: 32, from: Source::Air(put), older: Vec::new() };
    title[..64].fill(3);
    let undo = |reference: &[u8]| would_undo(&f, at + 16, at + 16 + 8, reference);
    assert!(!undo(&[3; 8]), "it holds what is there: nothing is sent");
    assert!(undo(&[1; 8]));
    assert!(!undo(&[]), "not asked");
    title[..64].fill(9);
    assert!(!undo(&[1; 8]), "what is sent is what was taken");
}

/// What must wait does, and reads what it reads without the switch.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn what_is_not_known_waits_as_ever() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7401) else { return };
    let mut nothing = |_: &mut Rig| {};
    for with in [With::Shader, With::Copy, With::Title, With::CpuOnly, With::Gone, With::Twice, With::Behind, With::Sent, With::Told, With::Taken, With::Elsewhere] {
        let mut rounds = Vec::new();
        for mode in [Mode::Off, Mode::On] {
            fresh();
            card_steps::learn_page(rig.start + PLACE);
            set_mode(Some(mode));
            let answered = counted(C::Answered);
            rounds.push(rig.round(1, with, HOLDS, &mut nothing));
            assert_eq!(counted(C::Answered), answered, "{with:?} {mode:?}");
        }
        println!("{with:?}: {:?}", rounds[1]);
        assert_eq!(rounds[0], rounds[1], "{with:?}");
        assert_eq!(rounds[1].waited, 1, "{with:?}");
    }
    fresh();
}

/// A submission that did not wait is compared at its landing but for the fills
/// answered: another of its fills that the title writes late is learned, and
/// so is a source its copy at its place took; the next one waits for them.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn the_rest_of_a_submission_is_still_learned() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7501) else { return };
    set_mode(Some(Mode::On));
    let answered = counted(C::Answered);
    let on = rig.round(1, With::Late, HOLDS, &mut |_| {});
    assert_eq!(counted(C::Answered) - answered, 1);
    assert_eq!(on.read[0], [0x41; 64]);
    assert!(card_steps::is_learned(rig.start + PLACE + 0x5000), "the fill written late");
    assert!(card_steps::is_learned(rig.start + SOURCE + 0x800), "the source written late");
    let landings = card_steps::LANDINGS.lock().unwrap_or_else(|e| e.into_inner());
    let mine = landings.iter().rev().find(|l| l.0.iter().any(|p| p.0 == rig.start + PLACE + 0x5000)).expect("compared");
    assert!(mine.0.iter().all(|p| p.1 <= rig.start + PLACE || p.0 >= rig.start + PLACE + 64), "an answered fill is compared: {:?}", mine.0);
    drop(landings);
    let on = rig.round(2, With::Nothing, HOLDS, &mut |_| {});
    assert_eq!((on.waited, on.read[0].as_slice()), (1, &[0x42; 64][..]), "it takes a learned source");
    fresh();
}

/// A landing that finds something else under a copy it put: the page is never
/// answered again.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn a_place_found_otherwise_is_not_answered_again() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7601) else { return };
    set_mode(Some(Mode::On));
    let differed = counted(C::Differed);
    assert_eq!(rig.round(1, With::Nothing, HOLDS, &mut |_| {}).waited, 0);
    assert_eq!(counted(C::Differed), differed);
    // The title writes there with a copy in the air.
    let a = rig.host.new_list().unwrap();
    rig.holds_card(&a, HOLDS);
    rig.copies(&a, SOURCE);
    rig.send(a);
    rig.fill(PLACE + 4, 0xEE, 4);
    settle_now(WHY_SYNC);
    assert_eq!(counted(C::Differed) - differed, 1);
    assert_eq!(rig.round(2, With::Nothing, HOLDS, &mut |_| {}).waited, 1, "not again");
    // The card writes there what nobody declared.
    BAD.lock().unwrap().clear();
    assert_eq!(rig.round(3, With::Nothing, HOLDS, &mut |_| {}).waited, 0);
    let differed = counted(C::Differed);
    let (bytes, data) = rig.host.upload_buffer(4096).unwrap();
    // SAFETY: inside the mapping.
    unsafe { std::ptr::write_bytes(data, 0xE1, 16) };
    let a = rig.host.new_list().unwrap();
    rig.copies(&a, SOURCE);
    // SAFETY: an open list; live buffers.
    unsafe {
        a.list.CopyBufferRegion(&rig.second.buffer, rig.second.offset((rig.start + PLACE) as u64), &bytes, 0, 16);
        a.list.ResourceBarrier(&[transition(&rig.second.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
    }
    a.keep(&bytes);
    rig.send(a);
    settle_now(WHY_SYNC);
    assert_eq!(counted(C::Differed) - differed, 1);
    assert_eq!(rig.round(4, With::Nothing, HOLDS, &mut |_| {}).waited, 1, "not again");
    fresh();
    drop(rig.kept);
}

/// The shadow changes nothing, and sees what is planted.
#[test]
#[ignore = "wants VICTORY_RELAY=2 VICTORY_CARD_STEPS=2 and a process of its own"]
fn the_shadow_waits_as_ever_and_counts_what_is_wrong() {
    let _one = card_steps::tests::LEARNING.lock().unwrap_or_else(|e| e.into_inner());
    let _watched = watched();
    let Some(mut rig) = rig(0x7701) else { return };
    let mut nothing = |_: &mut Rig| {};
    let rest = |kind: Kind| REST[kind as usize].each_ref().map(|c| c.load(Ordering::Relaxed));
    let reasons = || REASONS.iter().map(|r| r.load(Ordering::Relaxed)).sum::<u64>();
    for with in [With::Nothing, With::Left, With::Three, With::Shader, With::Copy, With::Title, With::CpuOnly, With::Gone, With::Twice, With::Behind, With::Sent, With::Told, With::Taken, With::Elsewhere] {
        fresh();
        card_steps::learn_page(rig.start + PLACE);
        set_mode(Some(Mode::Off));
        let off = rig.round(1, with, HOLDS, &mut nothing);
        set_mode(Some(Mode::Shadow));
        BAD.lock().unwrap().clear();
        let before = (counted(C::Looked), counted(C::Answered), reasons(), counted(C::Read), counted(C::ReadDiffered));
        let own = counted(C::ReadOwn);
        let shadow = rig.round(1, with, HOLDS, &mut nothing);
        assert_eq!(off, shadow, "{with:?}");
        assert_eq!(shadow.waited, 1);
        assert_eq!(counted(C::Looked) - before.0, 1);
        let answered = u64::from(matches!(with, With::Nothing | With::Left | With::Three));
        assert_eq!((counted(C::Answered) - before.1, reasons() - before.2), (answered, 1 - answered), "{with:?}");
        assert_eq!((counted(C::Read) - before.3, counted(C::ReadDiffered) - before.4), (answered, 0), "{with:?}");
        assert_eq!(counted(C::ReadOwn) - own, answered, "{with:?}");
    }
    // Planted between the decision and the wait: at the place, at what the
    // copy takes, and at a fill written while its submission is in the air.
    fresh();
    card_steps::learn_page(rig.start + PLACE);
    let start = rig.start;
    rig.also = Some((
        true,
        std::sync::Arc::new(move || {
            // SAFETY: the test's own title memory.
            unsafe {
                std::ptr::write_bytes((start + PLACE + 4) as *mut u8, 0xEE, 4);
                std::ptr::write_bytes((start + SOURCE + 0x800) as *mut u8, 0xEE, 4);
            }
        }),
    ));
    let (differed, copies, would) = (counted(C::ReadDiffered), rest(Kind::Placed), WOULD_LEARN.lock().unwrap().len());
    rig.round(1, With::Late, HOLDS, &mut nothing);
    assert_eq!(counted(C::ReadDiffered) - differed, 1, "the fill read what the title wrote");
    let now = rest(Kind::Placed);
    assert_eq!((now[0] - copies[0], now[1] - copies[1], now[2] - copies[2]), (1, 1, 1), "the source changed, and no flight did it");
    assert_eq!(WOULD_LEARN.lock().unwrap().len() - would, 2, "the fill written late, and the source, as with the switch on");
    // Title bytes that would be sent under an answer: what the switch on
    // undoes before sending, the shadow tells at the decision, and counts all
    // sends there are.
    let place = rig.start + PLACE;
    for mode in [Mode::Off, Mode::Shadow, Mode::On] {
        set_mode(Some(mode));
        for other in [true, false] {
            fresh();
            card_steps::learn_page(place);
            let before = (counted(C::Meanwhile), counted(C::MeanwhileMost), counted(C::Answered));
            if other {
                // (What its host copy holds there is not title memory's.)
                rig.also = Some((
                    true,
                    std::sync::Arc::new(move || {
                        // SAFETY: the test's own title memory: written, and as it was.
                        unsafe { std::ptr::write_volatile(place as *mut u8, std::ptr::read_volatile(place as *const u8)) };
                    }),
                ));
            }
            let round = rig.round(3, With::Left, HOLDS, &mut |rig| {
                if other {
                    rig.second.placed_copy(place + 4, &[0x77; 8]);
                }
            });
            let counts = (counted(C::Meanwhile) - before.0, counted(C::MeanwhileMost) - before.1, counted(C::Answered) - before.2);
            let undone = u64::from(other);
            let wanted = match mode {
                Mode::Off => (0, 0, 0),
                // (All sends: the landing's echo among them.)
                Mode::Shadow => (undone, 1, 1),
                Mode::On => (undone, 0, 1),
            };
            assert_eq!(counts, wanted, "{mode:?} {other}");
            // (Undone: what the landing leaves, where the planted bytes are
            // taken for the title's: they were merged under its writes.)
            let mut wanted = [0x43; 64];
            if mode == Mode::On && other {
                wanted[4..12].fill(0x23);
            }
            assert_eq!(round.read[0], wanted, "{mode:?} {other}");
        }
    }
    fresh();
}
