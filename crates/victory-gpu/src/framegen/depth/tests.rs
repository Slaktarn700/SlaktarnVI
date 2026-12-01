use super::super::*;
use super::*;

/// A road and the rear of a car the camera keeps its distance to, as in a
/// play session's picture.
const SIZE: [u32; 2] = [1280, 720];
const FOV: f32 = 0.4718;
const NEAR: f32 = 0.15;
const FAR: f32 = 10000.0;
const HEIGHT: f32 = 2.1;
const CAR: f32 = 9.6;
const PITCH: f32 = -0.03;
const FLAGS: u32 = INVERTED;
/// The distance driven in a frame: 4 m, 80 m/s at 20 frames a second or 57
/// at 14; the ghost began at 2.
const STEP: f32 = 4.0;

/// The camera at `z`, come `step` in the frame.
fn pose(z: f32, step: f32) -> Pose {
    let (c, s) = (PITCH.cos(), PITCH.sin());
    let tall = (FOV * 0.5).tan();
    // It does not turn: what was at v of this view was at v + step ahead,
    // as the pitch has it.
    let rows = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, -s * step / tall], [0.0, 0.0, 1.0, c * step]];
    let before = super::super::camera::Reprojection { rows, moved: step.abs() };
    Pose { position: [0.0, HEIGHT, z], right: [1.0, 0.0, 0.0], up: [0.0, c, -s], forward: [0.0, s, c], before }
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.into_iter().zip(b).map(|(x, y)| x * y).sum()
}

struct Pixel {
    /// 0 the sky, 1 the road, 2 the car.
    kind: u8,
    z: f32,
    color: [f32; 3],
    /// Where it was a frame ago (display pixels), and how far.
    motion: [f32; 2],
    z_before: f32,
}

fn pixel(x: u32, y: u32, camera: f32, step: f32) -> Pixel {
    let tall = (FOV * 0.5).tan();
    let wide = tall * SIZE[0] as f32 / SIZE[1] as f32;
    let ndc = [(x as f32 + 0.5) / SIZE[0] as f32 * 2.0 - 1.0, 1.0 - (y as f32 + 0.5) / SIZE[1] as f32 * 2.0];
    let now = pose(camera, step);
    let ray: [f32; 3] = std::array::from_fn(|i| now.right[i] * ndc[0] * wide + now.up[i] * ndc[1] * tall + now.forward[i]);
    let mut p = Pixel { kind: 0, z: FAR, color: [0.5, 0.6, 0.9], motion: [0.0; 2], z_before: FAR };
    if ray[1] < 0.0 && -HEIGHT / ray[1] < FAR {
        let z = -HEIGHT / ray[1];
        let square = ((ray[0] * z * 3.0).floor() as i64 * 7 + ((camera + ray[2] * z) * 3.0).floor() as i64 * 13).rem_euclid(5);
        p = Pixel { kind: 1, z, color: [0.35 + 0.024 * square as f32; 3], ..p };
    }
    let rear = CAR / ray[2];
    let (rx, ry) = (ray[0] * rear, HEIGHT + ray[1] * rear);
    if rx.abs() < 0.95 && (0.35..1.35).contains(&ry) && rear < p.z {
        p = Pixel { kind: 2, z: rear, color: [0.1, 0.5, 0.6], ..p };
    }
    if ray[1] < 0.0 {
        let top = (1.35 - HEIGHT) / ray[1];
        if (ray[0] * top).abs() < 0.95 && (CAR..CAR + 4.5).contains(&(ray[2] * top)) && top < p.z {
            p = Pixel { kind: 2, z: top, color: [0.15, 0.45, 0.5], ..p };
        }
    }
    p.z_before = p.z;
    if p.kind == 1 {
        let before = pose(camera - step, step);
        let from: [f32; 3] = std::array::from_fn(|i| now.position[i] + ray[i] * p.z - before.position[i]);
        let z = dot(from, before.forward);
        let was = [dot(from, before.right) / (z * wide), dot(from, before.up) / (z * tall)];
        p.motion = [(was[0] - ndc[0]) * 0.5 * SIZE[0] as f32, (ndc[1] - was[1]) * 0.5 * SIZE[1] as f32];
        p.z_before = z;
    }
    p
}

fn device_depth(z: f32) -> f32 {
    let [offset, over] = planes(FAR, NEAR, FLAGS);
    (over / z + offset).clamp(0.0, 1.0)
}

fn half(v: f32) -> u16 {
    // Rounded toward zero is near enough for motion.
    let b = v.to_bits();
    let exponent = ((b >> 23) & 0xff) as i32 - 112;
    let sign = (b >> 16 & 0x8000) as u16;
    if exponent <= 0 { sign } else { sign | ((exponent as u16) << 10) | (b >> 13 & 0x3ff) as u16 }
}

fn host_texture(device: &ID3D12Device, format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> Arc<HostTexture> {
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(SIZE[0]),
        Height: SIZE[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: flags,
        ..Default::default()
    };
    let mut texture: Option<ID3D12Resource> = None;
    // SAFETY: plain creation.
    unsafe {
        device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() },
                crate::host::not_resident(),
                &desc,
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut texture,
            )
            .unwrap();
    }
    let texture = texture.unwrap();
    crate::host::resident(device, &texture).unwrap();
    Arc::new(HostTexture::new(texture, 0x400))
}

fn to(list: &HostList, texture: &Arc<HostTexture>, state: u32) {
    if let Some(barrier) = list.move_texture(texture, state) {
        // SAFETY: an open list and a texture its states hold.
        unsafe { list.list.ResourceBarrier(&[barrier]) };
    }
}

/// Puts four bytes a texel in the texture's first plane.
fn put(list: &HostList, texture: &Arc<HostTexture>, texels: &[[u8; 4]]) {
    let host = host().unwrap();
    let mut footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
    let mut total = 0;
    // SAFETY: a live texture; outputs for one subresource.
    unsafe { host.device.GetCopyableFootprints(&texture.texture.GetDesc(), 0, 1, 0, Some(&mut footprint), None, None, Some(&mut total)) };
    let (buffer, data) = host.upload_buffer(total).unwrap();
    for (y, row) in texels.chunks(SIZE[0] as usize).enumerate() {
        // SAFETY: a row of the mapped footprint.
        unsafe { std::ptr::copy_nonoverlapping(row.as_ptr().cast::<u8>(), data.add(y * footprint.Footprint.RowPitch as usize), row.len() * 4) };
    }
    to(list, texture, 0x400);
    // SAFETY: locations naming live resources (borrowed pointers), an open
    // list that keeps the buffer.
    unsafe {
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let into = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(&texture.texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
        };
        list.list.CopyTextureRegion(&into, 0, 0, 0, &from, None);
    }
    list.keep(&buffer);
}

/// The texels of a finished read-back.
fn texels(buffer: &ID3D12Resource, footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT) -> Vec<[u8; 4]> {
    let f = footprint.Footprint;
    let mut data = std::ptr::null_mut();
    let mut out = Vec::new();
    // SAFETY: a finished read-back buffer that holds the footprint.
    unsafe {
        buffer.Map(0, None, Some(&mut data)).unwrap();
        for y in 0..f.Height {
            let row = data.cast::<u8>().add((y * f.RowPitch) as usize).cast::<[u8; 4]>();
            out.extend((0..f.Width as usize).map(|x| row.add(x).read_unaligned()));
        }
        buffer.Unmap(0, None);
    }
    out
}

struct Scene {
    depth: Arc<HostTexture>,
    motion: Arc<HostTexture>,
    color: Arc<HostTexture>,
}

impl Scene {
    fn new(device: &ID3D12Device) -> Self {
        Self {
            depth: host_texture(device, DXGI_FORMAT_R32G8X24_TYPELESS, D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL),
            motion: host_texture(device, DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET),
            color: host_texture(device, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE),
        }
    }

    /// Draws frame `n`, readable in `list`.
    fn draw(&self, list: &HostList, n: u32, step: f32) -> Vec<Pixel> {
        let pixels: Vec<Pixel> = (0..SIZE[1]).flat_map(|y| (0..SIZE[0]).map(move |x| pixel(x, y, n as f32 * step, step))).collect();
        put(list, &self.depth, &pixels.iter().map(|p| device_depth(p.z).to_le_bytes()).collect::<Vec<_>>());
        let motion = |p: &Pixel| (u32::from(half(p.motion[1])) << 16 | u32::from(half(p.motion[0]))).to_le_bytes();
        put(list, &self.motion, &pixels.iter().map(motion).collect::<Vec<_>>());
        let color = |p: &Pixel| [0, 1, 2, 3].map(|i| p.color.get(i).map_or(255, |c| (c * 255.0) as u8));
        put(list, &self.color, &pixels.iter().map(color).collect::<Vec<_>>());
        for t in [&self.depth, &self.motion, &self.color] {
            to(list, t, HOST_NON_PIXEL_SHADER_RESOURCE);
        }
        pixels
    }
}

fn frame_inputs() -> FrameInputs {
    FrameInputs {
        render: SIZE,
        motion_scale: [1.0; 2],
        frame_time_ms: 50.0,
        camera: [FAR, NEAR, FOV, 0.0],
        flags: FLAGS,
        depth_desc: [2, 28, SIZE[0], SIZE[1], 1, 1, 0, 0],
        motion_desc: [2, 18, SIZE[0], SIZE[1], 1, 1, 0, 2],
        ..Default::default()
    }
}

#[test]
fn view_depths_are_the_generators() {
    for (flags, far) in [(INVERTED, 0.0f32), (INVERTED | INFINITE, 0.0), (0, 1.0), (INFINITE, 1.0)] {
        let [offset, over] = planes(FAR, NEAR, flags);
        // The near plane is at the other end of the device's depth.
        let near = over / (1.0 - far - offset);
        assert!((near - NEAR).abs() < 1e-4, "{flags}: {near}");
        assert!(over / (far - offset) > 9000.0 || flags & INFINITE != 0, "{flags}");
    }
}

#[test]
fn a_cut_and_motion_of_another_size_move_nothing() {
    let frame = frame_inputs();
    assert!(constants(&frame, &pose(4.0, 4.0), SIZE).is_some());
    assert!(constants(&frame, &pose(60.0, 60.0), SIZE).is_none());
    assert!(constants(&frame, &pose(0.0, f32::NAN), SIZE).is_none());
    assert!(constants(&frame, &pose(4.0, 4.0), [640, 360]).is_none());
    let at_display = FrameInputs { flags: FLAGS | MOTION_AT_DISPLAY, ..frame };
    assert!(constants(&at_display, &pose(4.0, 4.0), SIZE).is_none());
}

/// The road gets the depth it had a frame ago, the car and the sky keep
/// theirs. A camera that does not fit the motion moves nothing; nor does one
/// that is unknown, or a reset. Backwards nothing is farther a frame ago.
#[test]
fn what_stands_still_gets_its_depth_of_a_frame_ago() {
    let Some(host) = host() else { return };
    let scene = Scene::new(&host.device);
    for (case, driven, known, reset) in [("forward", STEP, STEP, false), ("back", -STEP, -STEP, false), ("wrong", STEP, -STEP, false), ("reset", STEP, STEP, true)] {
        let mut before = Before::default();
        let list = host.new_list().unwrap();
        let pixels = scene.draw(&list, 3, driven);
        let inputs = [&scene.depth, &scene.motion];
        assert!(before.record(&host.device, &list, inputs, &frame_inputs(), None, false).is_none(), "no camera");
        let given = before.record(&host.device, &list, inputs, &frame_inputs(), Some(pose(0.0, known)), reset);
        assert_eq!(given.is_none(), reset, "{case}");
        let Some(given) = given else {
            list.close();
            host.execute(&[&list]);
            list.reset();
            continue;
        };
        let given = Arc::new(HostTexture::new(given, HOST_NON_PIXEL_SHADER_RESOURCE));
        to(&list, &given, 0x800);
        let (buffer, footprint) = crate::capture::read_back(&host.device, &list.list, &given.texture).unwrap();
        list.keep(&buffer);
        to(&list, &given, HOST_NON_PIXEL_SHADER_RESOURCE);
        list.close();
        host.execute(&[&list]);
        let mut moved = 0;
        for (p, got) in pixels.iter().zip(texels(&buffer, &footprint)) {
            let got = f32::from_le_bytes(got);
            let own = device_depth(p.z);
            // Beyond a kilometre the depth's own steps are coarse.
            let wanted = if case == "forward" && p.kind == 1 && p.z < 1000.0 { device_depth(p.z_before) } else { own };
            let near = (got - wanted).abs() <= wanted * 2e-3 + 1e-6;
            assert!(near || p.z >= 1000.0, "{case}: kind {} at {} m: {got}, not {wanted}", p.kind, p.z);
            moved += u32::from(got < own * 0.999);
        }
        assert_eq!(moved > 100_000, case == "forward", "{case}: {moved}");
        list.reset();
    }
}

/// `ffxDispatchDescFrameGeneration`, whole.
#[repr(C)]
struct Dispatch {
    generate: super::super::Generate,
    tail: [u64; 8],
}

/// With AMD's own generator (`VICTORY_FG_TEST_DIR`: the folder of its DLL;
/// skipped without): a frame between two, and how much of the road it shows
/// the car on. `VICTORY_FG_TEST_OUT`: a folder for the pictures.
#[test]
fn amds_generator_paints_no_car_on_the_road() {
    let (Some(host), Some(dir)) = (host(), std::env::var_os("VICTORY_FG_TEST_DIR")) else { return };
    let _alone = super::super::tests::alone();
    super::super::load(std::path::Path::new(&dir), false).unwrap();
    let api = super::super::api().unwrap();
    let mut ghosts = Vec::new();
    for (name, lifted) in [("as-it-is", false), ("depth-before", true)] {
        let mut backend = BackendDx12 { header: header(BACKEND_DX12), device: host.device.as_raw() };
        let mut version = Version { header: Header { kind: VERSION, next: &mut backend.header }, version: (4 << 22) | 2 };
        let id = api.legacy_providers.unwrap().generator;
        let mut provider = ProviderOverride { header: Header { kind: OVERRIDE_VERSION, next: &mut version.header }, id };
        let mut args = Create { header: Header { kind: CREATE, next: &mut provider.header }, flags: FLAGS, display: SIZE, max_render: SIZE, format: RGBA8_UNORM };
        let context = Context::create(api, &mut args.header).unwrap();
        let scene = Scene::new(&host.device);
        let output = host_texture(&host.device, DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS);
        let mut before = Before::default();
        let mut kept = None;
        let resource = |t: &Arc<HostTexture>, description, state| Resource { resource: t.texture.as_raw(), description, state };
        let picture = [TEXTURE_2D, RGBA8_UNORM, SIZE[0], SIZE[1], 1, 1, 0, 0];
        const LAST: u32 = 13;
        for n in 0..=LAST {
            let none = Resource { resource: null_mut(), description: [0; 8], state: 0 };
            let mut configure = Configure {
                header: header(CONFIGURE),
                swapchain: null_mut(),
                present_callback: null(),
                present_user: null_mut(),
                generate_callback: None,
                generate_user: null_mut(),
                enabled: true,
                allow_async: false,
                hudless: none,
                // The swap chain is not told.
                flags: 1 << 3,
                only_generated: false,
                rect: [0, 0, SIZE[0] as i32, SIZE[1] as i32],
                id: u64::from(n),
            };
            assert_eq!(context.configure(&mut configure), OK, "configure");
            let list = host.new_list().unwrap();
            scene.draw(&list, n, STEP);
            to(&list, &output, 0x8);
            let frame = frame_inputs();
            let mut depth = resource(&scene.depth, frame.depth_desc, FFX_COMPUTE_READ);
            let given = before.record(&host.device, &list, [&scene.depth, &scene.motion], &frame, Some(pose(n as f32 * STEP, STEP)), n == 0);
            if let Some(given) = given.filter(|_| lifted) {
                depth.resource = given.as_raw();
            }
            let mut prepare = Prepare {
                header: header(PREPARE),
                id: u64::from(n),
                flags: 0,
                list: list.list.as_raw(),
                render: SIZE,
                jitter: [0.0; 2],
                scale: [1.0; 2],
                time_ms: 50.0,
                reset: n == 0,
                camera: frame.camera,
                depth,
                motion: resource(&scene.motion, frame.motion_desc, FFX_COMPUTE_READ),
                camera_position: [0.0; 3],
                camera_up: [0.0, 1.0, 0.0],
                camera_right: [1.0, 0.0, 0.0],
                camera_forward: [0.0, 0.0, 1.0],
            };
            assert_eq!(context.dispatch(&mut prepare.header), OK, "prepare");
            let mut dispatch = Dispatch {
                generate: super::super::Generate {
                    header: header(0x20003),
                    list: list.list.as_raw(),
                    color: resource(&scene.color, picture, FFX_COMPUTE_READ),
                    // Unordered access.
                    output: [resource(&output, picture, 1 << 1), none, none, none],
                    count: 1,
                },
                tail: [0; 8],
            };
            // The rest by its offsets: reset, transfer function, luminances,
            // the rectangle and the frame.
            let base = (&raw mut dispatch).cast::<u8>();
            // SAFETY: inside the structure, which is larger than AMD's.
            unsafe {
                base.add(268).cast::<bool>().write(n == 0);
                base.add(272).cast::<u32>().write(0);
                base.add(276).cast::<[f32; 2]>().write_unaligned([0.0, 200.0]);
                base.add(284).cast::<[i32; 4]>().write_unaligned([0, 0, SIZE[0] as i32, SIZE[1] as i32]);
                base.add(304).cast::<u64>().write(u64::from(n));
            }
            assert_eq!(context.dispatch(&mut dispatch.generate.header), OK, "generate");
            if n == LAST {
                to(&list, &output, 0x800);
                let read = crate::capture::read_back(&host.device, &list.list, &output.texture).unwrap();
                list.keep(&read.0);
                kept = Some(read);
            }
            list.close();
            host.execute(&[&list]);
            list.reset();
        }
        let (buffer, footprint) = kept.unwrap();
        let got = texels(&buffer, &footprint);
        if let Some(out) = std::env::var_os("VICTORY_FG_TEST_OUT") {
            let mut ppm = format!("P6\n{} {}\n255\n", SIZE[0], SIZE[1]).into_bytes();
            ppm.extend(got.iter().flat_map(|t| [t[0], t[1], t[2]]));
            std::fs::write(std::path::Path::new(&out).join(format!("{name}.ppm")), ppm).unwrap();
        }
        // The frame half way: the car's blue where the road is (with a
        // border of the car left out).
        let middle = (LAST as f32 - 0.5) * STEP;
        let road = |x: i64, y: i64| {
            (0..SIZE[0] as i64).contains(&x) && (0..SIZE[1] as i64).contains(&y) && pixel(x as u32, y as u32, middle, STEP).kind != 2
        };
        let ghost = got
            .iter()
            .enumerate()
            .filter(|(_, t)| i32::from(t[2]) - i32::from(t[0]) > 20)
            .map(|(i, _)| ((i as u32 % SIZE[0]) as i64, (i as u32 / SIZE[0]) as i64))
            .filter(|(x, y)| pixel(*x as u32, *y as u32, middle, STEP).kind == 1)
            .filter(|(x, y)| [(-3, 0), (3, 0), (0, -3), (0, 3)].iter().all(|(a, b)| road(x + a, y + b)))
            .count();
        println!("{name}: the car on {ghost} pixels of the road");
        ghosts.push(ghost);
    }
    assert!(ghosts[0] > 1000, "the scene shows it: {ghosts:?}");
    assert!(ghosts[1] * 10 < ghosts[0], "{ghosts:?}");
}
