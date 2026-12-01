//! A texture the card writes by a copy is not overwritten by title memory, and
//! does not start from it, whatever order its uploads are recorded and
//! submitted in.

use super::*;
use std::sync::atomic::Ordering::Relaxed;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

/// Bytes of a row of blocks, and rows, of the textures of these tests.
const PITCH: usize = 1024;
const ROWS: usize = 64;
const SHADER_RESOURCE: u32 = 0xc0;

/// A list of the title's.
struct List {
    this: This,
    allocator: This,
}

impl List {
    fn new() -> List {
        let null = std::ptr::null();
        let mut allocator = null;
        assert_eq!(create_allocator(null, 0, &ALLOCATOR_IIDS[0], &mut allocator), S_OK);
        let this = Box::into_raw(boxed(0, null, false)) as This;
        List { this, allocator }
    }

    fn host(&self) -> &crate::host::HostList {
        host_list(self.this).unwrap()
    }

    fn close(&self) {
        self.host().close();
    }
}

impl Drop for List {
    fn drop(&mut self) {
        object::release_boxed::<super::List>(self.this);
        object::release_boxed::<Allocator>(self.allocator);
    }
}

/// A 256x256 texture of 16-byte blocks in memory of its own, one byte all over
/// of it.
struct Title(This);

impl Title {
    fn new(fill: u8) -> Title {
        Title::of([3u32, 0, 0, 0, 256, 0, 256, 0x1_0001, 98, 1, 0, 0x105, 0, 0], fill)
    }

    fn of(desc: [u32; 14], fill: u8) -> Title {
        use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc};
        let len = crate::resource::placed_bytes(&desc).unwrap() as usize;
        // SAFETY: memory of our own that stays.
        let at = unsafe { VirtualAlloc(std::ptr::null(), len, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) }.cast::<u8>();
        // SAFETY: as above.
        unsafe { std::ptr::write_bytes(at, fill, len) };
        let texture = crate::resource::texture_at(at as u64, &desc).unwrap();
        crate::resource::want_level(texture, 0);
        Title(texture)
    }

    fn copy(&self) -> std::sync::Arc<crate::resource::HostTexture> {
        crate::resource::host_copy(self.0).unwrap()
    }

    /// As a draw's table does.
    fn draw(&self, list: &List) {
        crate::texture::upload(list.host(), self.0, &self.copy().texture);
        ensure_state(list.host(), self.0, SHADER_RESOURCE);
    }

    /// As the pass over the textures picked by index does.
    fn pick(&self, list: &List) {
        crate::texture::PICKING.set(Some(u64::MAX));
        self.draw(list);
        crate::texture::PICKING.set(None);
        crate::texture::unstage(self.0);
    }

    /// The title copies the left upper quarter of `from` here.
    fn bake(&self, list: &List, from: &Title) {
        self.bake_at(list, from, 0);
    }

    /// That into the quarter at `(at, at)`.
    fn bake_at(&self, list: &List, from: &Title, at: u32) {
        // SAFETY: plain data.
        let mut footprint: crate::resource::PlacedFootprint = unsafe { std::mem::zeroed() };
        footprint.offset = 0;
        let place = |texture: &Title| CopyLocation { resource: texture.0, kind: 0, footprint };
        let quarter = [0u32, 0, 0, 128, 128, 1];
        copy_texture_region(list.this, &place(self), at, at, 0, &place(from), &quarter);
    }

    /// Records a read of all of it into `list`, with no upload of ours.
    fn read(&self, list: &List) -> ID3D12Resource {
        self.read_as(list, 0, DXGI_FORMAT(98), [256, 256], None)
    }

    /// The byte all over the left upper 128x128 texels of a level, of four
    /// bytes each.
    fn level(&self, level: u32) -> u8 {
        let list = List::new();
        let side = D3D12_BOX { left: 0, top: 0, front: 0, right: 128, bottom: 128, back: 1 };
        let back = self.read_as(&list, level, DXGI_FORMAT(28), [128, 128], Some(side));
        run(&[&list]);
        let [inside, right, low, corner] = quarters(&back);
        assert_eq!([right, low, corner], [inside; 3]);
        inside
    }

    fn read_as(&self, list: &List, level: u32, format: DXGI_FORMAT, [width, height]: [u32; 2], part: Option<D3D12_BOX>) -> ID3D12Resource {
        let copy = self.copy();
        ensure_state(list.host(), self.0, COPY_SOURCE);
        let back = crate::host::host().unwrap().read_back_buffer((PITCH * ROWS) as u64).unwrap();
        let to = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: a borrowed pointer the location never releases.
            pResource: unsafe { std::mem::transmute_copy(&back) },
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
                PlacedFootprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                    Offset: 0,
                    Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                        Format: format,
                        Width: width,
                        Height: height,
                        Depth: 1,
                        RowPitch: (PITCH * ROWS) as u32 / if format.0 == 28 { height } else { ROWS as u32 },
                    },
                },
            },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            // SAFETY: as above.
            pResource: unsafe { std::mem::transmute_copy(&copy.texture) },
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: level },
        };
        // SAFETY: an open list, live resources.
        unsafe { list.host().list.CopyTextureRegion(&to, 0, 0, 0, &from, part.as_ref().map(std::ptr::from_ref)) };
        list.host().keep(&back);
        back
    }

    /// What it holds now: in the quarter, and around it.
    fn now(&self) -> (u8, u8) {
        let list = List::new();
        let back = self.read(&list);
        run(&[&list]);
        bytes(&back)
    }
}

fn run(lists: &[&List]) {
    lists.iter().for_each(|list| list.close());
    again(lists);
}

/// Closed lists, submitted.
fn again(lists: &[&List]) {
    let _one = crate::watch::submission_in_test();
    let lists: Vec<_> = lists.iter().map(|list| list.host()).collect();
    crate::host::host().unwrap().execute(&lists);
}

/// What a read found: the byte all over the left upper quarter, and the one
/// all over the rest.
fn bytes(back: &ID3D12Resource) -> (u8, u8) {
    let [inside, a, b, c] = quarters(back);
    assert_eq!([a, b], [c, c]);
    (inside, c)
}

/// The byte all over each quarter: left upper, right upper, left lower, right
/// lower.
fn quarters(back: &ID3D12Resource) -> [u8; 4] {
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy ran; the mapping spans the buffer.
    let seen = unsafe {
        back.Map(0, None, Some(&mut data)).unwrap();
        let seen = std::slice::from_raw_parts(data.cast::<u8>(), PITCH * ROWS).to_vec();
        back.Unmap(0, None);
        seen
    };
    let low = ROWS / 2 * PITCH;
    let of = [seen[0], seen[PITCH - 1], seen[low], seen[low + PITCH - 1]];
    let quarter = |i: usize| usize::from(i % PITCH >= PITCH / 2) + 2 * usize::from(i / PITCH >= ROWS / 2);
    assert!(seen.iter().enumerate().all(|(i, b)| *b == of[quarter(i)]));
    of
}

/// What the title fills and then bakes over: the source's bytes, 7, around
/// them zeros.
const BAKED: (u8, u8) = (7, 0);

/// Only the pass over the textures picked by index brought the texture in the
/// list of its first copy: zeros around what is copied, as when it did so in
/// an earlier list; what reads it before the copy finds the title's. With a
/// draw's table, before or after the pass, the title's stays.
#[test]
fn a_pick_in_the_list_of_the_first_copy_keeps_no_title_bytes() {
    if crate::host::host().is_none() {
        return;
    }
    let from = Title::new(7);
    // In an earlier list, as it always was.
    let title = Title::new(1);
    let (pass, list) = (List::new(), List::new());
    title.pick(&pass);
    title.bake(&list, &from);
    run(&[&pass, &list]);
    assert_eq!(title.now(), BAKED);
    // In the same one.
    let title = Title::new(2);
    let list = List::new();
    title.pick(&list);
    let before = title.read(&list);
    title.bake(&list, &from);
    run(&[&list]);
    assert_eq!((bytes(&before), title.now()), ((2, 2), BAKED));
    // Where a pass of another list has its staging buffer there still.
    let title = Title::new(3);
    let (pass, list) = (List::new(), List::new());
    crate::texture::PICKING.set(Some(u64::MAX));
    title.draw(&pass);
    crate::texture::PICKING.set(None);
    title.bake(&list, &from);
    crate::texture::unstage(title.0);
    run(&[&pass, &list]);
    assert_eq!(title.now(), BAKED);
    // A draw's table keeps the title's.
    for order in 0..4 {
        let title = Title::new(4);
        let list = List::new();
        if order & 1 != 0 {
            title.pick(&list);
        }
        title.draw(&list);
        // (Its staging buffer gone meanwhile: the list's word counts.)
        if order & 2 != 0 {
            crate::texture::unstage(title.0);
            title.pick(&list);
        }
        title.bake(&list, &from);
        run(&[&list]);
        assert_eq!(title.now(), (7, 4), "order {order}");
    }
}

/// An upload recorded before the card's first copy and submitted after it does
/// not put title memory over it; one submitted before it, or in its own list,
/// runs.
#[test]
fn an_upload_submitted_behind_the_cards_copy_is_left_out() {
    if crate::host::host().is_none() {
        return;
    }
    let from = Title::new(7);
    // (Both kinds of upload; and the lists in one submission and in two.)
    for (pick, apart) in [(true, true), (true, false), (false, true), (false, false)] {
        let title = Title::new(1);
        let (a, b) = (List::new(), List::new());
        if pick {
            title.pick(&a);
        } else {
            title.draw(&a);
        }
        let seen = title.read(&a);
        if !pick {
            // The copy must take the zeros: a staging buffer gone meanwhile.
            crate::texture::unstage(title.0);
        }
        title.bake(&b, &from);
        if apart {
            run(&[&b]);
            run(&[&a]);
        } else {
            run(&[&b, &a]);
        }
        assert_eq!((bytes(&seen), title.now()), (BAKED, BAKED), "pick {pick} apart {apart}");
    }
    // The other way round it runs, and what is in between finds it.
    let title = Title::new(2);
    let (a, b) = (List::new(), List::new());
    title.pick(&a);
    let seen = title.read(&a);
    title.bake(&b, &from);
    run(&[&a, &b]);
    assert_eq!((bytes(&seen), title.now()), ((2, 2), BAKED));
    // A copy recorded and not submitted yet stops nothing.
    let title = Title::new(3);
    let (a, b) = (List::new(), List::new());
    title.pick(&a);
    title.bake(&b, &from);
    run(&[&a]);
    assert_eq!(title.copy().card_wrote.load(Relaxed), 0);
    assert_eq!(title.now(), (3, 3));
    run(&[&b]);
    assert_eq!(title.now(), BAKED);
    // A list with both, submitted again: its upload is not.
    let title = Title::new(4);
    let list = List::new();
    title.pick(&list);
    let seen = title.read(&list);
    title.bake(&list, &from);
    run(&[&list]);
    assert_eq!((bytes(&seen), title.now()), ((4, 4), BAKED));
    again(&[&list]);
    assert_eq!((bytes(&seen), title.now()), (BAKED, BAKED));
    // The whole texture's copy counts as well.
    let title = Title::new(5);
    let (a, b) = (List::new(), List::new());
    title.pick(&a);
    copy_resource(b.this, title.0, from.0);
    run(&[&b, &a]);
    assert_eq!(title.now(), (7, 7));
}

/// The first copy goes over title memory, which a draw read, and another list
/// copies another part: both parts and the title's bytes around them are there
/// in whatever order the lists run, with the draw in a list of its own or not.
#[test]
fn title_memory_under_the_first_copy_is_there_in_any_order() {
    if crate::host::host().is_none() {
        return;
    }
    let from = Title::new(7);
    // (A list of the draw, or its place in that of the first copy; the order.)
    for (apart, order) in [(false, "bc"), (false, "cb"), (true, "abc"), (true, "acb"), (true, "cab"), (true, "cba"), (true, "bca")] {
        for submissions in [false, true] {
            let title = Title::new(4);
            let (a, b, c) = (List::new(), List::new(), List::new());
            title.draw(if apart { &a } else { &b });
            let drawn = title.read(if apart { &a } else { &b });
            title.bake(&b, &from);
            title.bake_at(&c, &from, 128);
            let lists: Vec<&List> = order
                .chars()
                .map(|l| match l {
                    'a' => &a,
                    'b' => &b,
                    _ => &c,
                })
                .collect();
            if submissions {
                lists.iter().for_each(|list| run(&[list]));
            } else {
                run(&lists);
            }
            let now = List::new();
            let back = title.read(&now);
            run(&[&now]);
            assert_eq!(quarters(&back), [7, 4, 4, 7], "{order} {submissions}");
            // The draw found the title's, but for what was copied before it.
            let drew = if apart { 'a' } else { 'b' };
            let before = |list: char| order.find(list) < order.find(drew);
            let found = |list: char| if list != drew && before(list) { 7 } else { 4 };
            assert_eq!(quarters(&drawn), [found('b'), 4, 4, found('c')], "{order} {submissions}");
            // Later lists bring nothing.
            let later = List::new();
            title.bake_at(&later, &from, 0);
            assert!(!later.host().used(title.0 as usize));
        }
    }
}

/// An upload is not left out behind a copy of a list that left the rest of the
/// texture as it was in the block, or no list would ever bring it.
#[test]
fn an_upload_behind_a_copy_over_nothing_runs() {
    if crate::host::host().is_none() {
        return;
    }
    let (from, title) = (Title::new(7), Title::new(4));
    let (b, c) = (List::new(), List::new());
    title.draw(&b);
    title.bake(&b, &from);
    // (Its staging buffer gone meanwhile: the copy brings nothing.)
    crate::texture::unstage(title.0);
    title.bake_at(&c, &from, 128);
    assert!(!c.host().used(title.0 as usize));
    run(&[&c, &b]);
    assert_eq!(title.now(), (7, 4));
}

/// A 256x256 RGBA8 texture of two levels.
const TWO_LEVELS: [u32; 14] = [3, 0, 0, 0, 256, 0, 256, 0x2_0001, 28, 1, 0, 0x105, 0, 0];

/// Records into `list` that the target `target` is all white; what is returned
/// lives until it has run.
fn white(list: &List, target: This) -> ID3D12DescriptorHeap {
    let device = &crate::host::host().unwrap().device;
    // SAFETY: an open list, live resources.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                ..Default::default()
            })
            .unwrap();
        let at = heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateRenderTargetView(crate::resource::host_resource(target).unwrap(), None, at);
        ensure_state(list.host(), target, 4);
        list.host().list.ClearRenderTargetView(at, &[1.0; 4], None);
        heap
    }
}

/// The title's bytes that a list brings under its copy, as another list wrote
/// the texture first, do not go over what that one wrote.
#[test]
fn title_memory_under_a_later_copy_goes_over_nothing() {
    if crate::host::host().is_none() {
        return;
    }
    let (from, title) = (Title::of(TWO_LEVELS, 7), Title::of(TWO_LEVELS, 9));
    let many = plain(4, 128);
    let (clear, a, b, c) = (List::new(), List::new(), List::new(), List::new());
    let _heap = white(&clear, many);
    title.draw(&a);
    // The left upper quarter of level 0, and then the right lower one.
    resolve(b.this, title.0, 0, many, 0, 28);
    title.bake_at(&c, &from, 128);
    assert!(c.host().used(title.0 as usize));
    run(&[&clear, &b, &c]);
    assert_eq!((title.level(0), title.level(1)), (255, 9));
    run(&[&a]);
    assert_eq!((title.level(0), title.level(1)), (255, 9));
}

/// A resolve into one level keeps an upload submitted behind it from that
/// level, and from no other.
#[test]
fn an_upload_behind_a_resolve_brings_the_other_levels() {
    if crate::host::host().is_none() {
        return;
    }
    let title = Title::of(TWO_LEVELS, 9);
    let copy = title.copy();
    // SAFETY: a live resource.
    assert_eq!(unsafe { copy.texture.GetDesc() }.MipLevels, 2);
    let many = plain(4, 256);
    let clear = List::new();
    let _heap = white(&clear, many);
    let (a, b) = (List::new(), List::new());
    title.draw(&a);
    resolve(b.this, title.0, 0, many, 0, 28);
    run(&[&clear, &b, &a]);
    assert_eq!((title.level(0), title.level(1)), (255, 9));
    // Not said to hold it all.
    assert!(copy.holds.lock().unwrap().is_none());
}

/// The host copy is not said to hold an upload that was left out.
#[test]
fn an_upload_left_out_is_not_noted_as_held() {
    if crate::host::host().is_none() {
        return;
    }
    let (from, title) = (Title::new(7), Title::new(1));
    let (a, b) = (List::new(), List::new());
    title.pick(&a);
    title.bake(&b, &from);
    run(&[&b, &a]);
    let copy = title.copy();
    assert_ne!(copy.card_wrote.load(Relaxed), 0);
    assert!(copy.holds.lock().unwrap().is_none());
    assert!(!crate::texture::unchanged(title.0, 0));
}

/// A resource with a square RGBA8 host texture of that side and so many
/// samples, a target if more than one.
fn plain(samples: u32, side: u32) -> This {
    let properties = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: side.into(),
        Height: side,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT(28),
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: samples, Quality: 0 },
        Flags: if samples > 1 { D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET } else { D3D12_RESOURCE_FLAG_NONE },
        ..Default::default()
    };
    let (null, mut made) = (std::ptr::null(), std::ptr::null());
    let hr = crate::resource::create_committed(
        null,
        std::ptr::from_ref(&properties).cast(),
        0,
        std::ptr::from_ref(&desc).cast(),
        0,
        null.cast(),
        &crate::resource::PAGEABLE_IIDS[0],
        &mut made,
    );
    assert_eq!(hr, S_OK);
    made
}

/// An upload on its way on the copy queue has landed before a list records the
/// card's write, by a copy or a resolve, and none is taken after it.
#[test]
fn an_upload_ahead_lands_before_the_cards_copy_is_recorded() {
    use crate::texture::ahead;
    if crate::host::host().is_none() {
        return;
    }
    let from = Title::new(7);
    let many = plain(4, 256);
    for way in 0..3 {
        let texture = |fill| if way == 2 { Title(plain(1, 256)) } else { Title::new(fill) };
        let write = |list: &List, title: &Title| match way {
            0 => title.bake(list, &from),
            1 => copy_resource(list.this, title.0, from.0),
            _ => resolve(list.this, title.0, 0, many, 0, 28),
        };
        let title = texture(1);
        let copy = title.copy();
        if !crate::pool::on() {
            return;
        }
        assert!(crate::pool::fresh(&copy.texture), "way {way}");
        assert_eq!(copy.flags() & 0x7, 0);
        let Some(ahead::Taken::New(job)) = ahead::claim(title.0, 0, u64::MAX) else { panic!("not taken, way {way}") };
        // (The pass lets go of it while it is on its way.)
        crate::texture::unstage(title.0);
        // Sent a while after the copy is asked for.
        let sender = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            ahead::send(&job);
        });
        let list = List::new();
        write(&list, &title);
        assert!(ahead::there(title.0), "recorded before the upload landed, way {way}");
        sender.join().unwrap();
        assert_eq!(copy.card_wrote.load(Relaxed), 0);
        run(&[&list]);
        assert_ne!(copy.card_wrote.load(Relaxed), 0, "way {way}");
        if way < 2 {
            assert_eq!(title.now(), [BAKED, (7, 7)][way]);
        }
        // None is taken once the write is recorded.
        let title = texture(2);
        let list = List::new();
        write(&list, &title);
        assert_eq!(title.copy().ahead.load(Relaxed), ahead::LISTED, "way {way}");
        assert!(ahead::claim(title.0, 0, u64::MAX).is_none());
        run(&[&list]);
    }
}

/// An upload that is not sent within a second is left out for good: the list
/// that waited goes on, and the copy queue does not bring it later.
#[test]
fn an_upload_ahead_not_sent_in_time_does_not_land_later() {
    use crate::texture::ahead;
    if crate::host::host().is_none() {
        return;
    }
    let (from, title) = (Title::new(7), Title::new(1));
    if !crate::pool::on() {
        return;
    }
    assert!(crate::pool::fresh(&title.copy().texture));
    let Some(ahead::Taken::New(job)) = ahead::claim(title.0, 0, u64::MAX) else { panic!("not taken") };
    crate::texture::unstage(title.0);
    let list = List::new();
    title.bake(&list, &from);
    run(&[&list]);
    let (told, heard) = std::sync::mpsc::channel();
    let also = told.clone();
    job.then(move |landed| told.send(landed).unwrap());
    ahead::send(&job);
    // (What waits for it is told that it did not land, then and later.)
    let wait = std::time::Duration::from_secs(20);
    assert_eq!(heard.recv_timeout(wait), Ok(false));
    job.then(move |landed| also.send(landed).unwrap());
    assert_eq!(heard.recv_timeout(wait), Ok(false));
    assert!(!ahead::there(title.0));
    assert_eq!(title.now(), BAKED);
}
