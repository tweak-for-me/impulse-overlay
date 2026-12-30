use super::*;

/// The phase is one for all: tests that open a frame take turns.
pub fn turn() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    lock(&TURN)
}

#[test]
fn a_frame_is_from_one_present_of_its_chain_to_the_next() {
    let _turn = turn();
    let watched = Watched::next(1);
    std::thread::scope(|scope| _ = scope.spawn(|| presented(true)));
    assert!(!is(OPEN), "another thread's Present");
    presented(true);
    presenting(2);
    presented(true);
    assert!(is(OPEN) && !watched.over());
    presenting(1);
    assert!(watched.over() && !watched.shown());
    presented(true);
    assert!(watched.shown());
    drop(watched);
    for (opened, closed) in [(false, true), (true, false)] {
        let watched = Watched::next(1);
        presented(opened);
        presenting(1);
        assert_eq!(watched.over(), opened);
        presented(closed);
        assert!(!watched.shown());
    }
    let watched = Watched::next(1);
    presented(true);
    presenting(1);
    // The next one, without a draw between them.
    presenting(1);
    assert!(!watched.over());
    drop(watched);
    assert!(!is(OPEN));
}

#[test]
fn a_smaller_scene_is_read_where_the_click_is() {
    let mut click = Click::new([1920, 1080], [1919, 540]).unwrap();
    let mut texel = |size, samples| click.spot(size, samples).map(|spot| spot.texel);
    assert_eq!(texel([1920, 1080], 1), Some([1919, 540]));
    assert_eq!(texel([1114, 626], 1), Some([1113, 313]));
    for (size, samples) in [([1024, 1024], 4), ([240, 135], 1)] {
        assert_eq!(texel(size, samples), None);
    }
    assert_eq!(click.why(), "no depth of a 1920x1080 screen, seen: 1024x1024x4 240x135x1");
    let sample = click.spot([1114, 626], 1).map(|spot| spot.sample(0.5, |_, _| 0.));
    assert_eq!(sample.map(|sample| (sample.at, sample.depth)), Some(([1113.5 / 1114., 0.5 + 0.5 / 626.], 0.5)));
    assert!(Click::new([1280, 720], [1500, 0]).is_none());
}

#[test]
fn a_view_in_the_corner_of_a_larger_texture_is_read_where_the_click_is() {
    // Icarus, with a square camera besides the main one, and without.
    let mut click = Click::new([1920, 1080], [960, 540]).unwrap();
    assert_eq!(click.spot([1284, 1024], 1), None);
    for size in [[1920., 1080.], [1281., 721.], [1024., 1024.], [641., 361.], [64., 36.]] {
        click.view([0.; 2], size);
    }
    click.view([10., 0.], [1284., 722.]);
    let view = Some(Spot { size: [1281, 721], texel: [640, 360] });
    assert_eq!([click.spot([1284, 1024], 1), click.spot([1284, 724], 1)], [view; 2]);
    assert_eq!(click.spot([642, 512], 1), Some(Spot { size: [641, 361], texel: [320, 180] }));
    assert_eq!(click.spot([1920, 1080], 1).map(|spot| spot.size), Some([1920, 1080]));
    for shadows in [[8192, 2048], [2048, 2048], [1024, 1024]] {
        assert_eq!(click.spot(shadows, 1), None);
    }
}

#[test]
fn dynamic_resolution_leaves_a_part_of_the_texture() {
    let _turn = turn();
    let (full, less, half) = ([1920., 1080.], [1440., 810.], [960., 540.]);
    let size = |frame: &dyn Fn(&mut Click)| {
        let mut click = Click::new([1920, 1080], [960, 540])?;
        frame(&mut click);
        click.spot([1920, 1080], 1).map(|spot| spot.size)
    };
    // Its viewport once, then a pass after another. The interface and the effects have no depth.
    let scene = |click: &mut Click| {
        click.pass(true);
        click.view([0.; 2], less);
        (0..8).for_each(|_| click.pass(true));
        click.pass(false);
        (0..20).for_each(|_| click.view([0.; 2], half));
        click.view([0.; 2], full);
    };
    assert_eq!(size(&scene), Some([1440, 810]));
    // A mirror in half the size is no reason to leave the whole.
    let mirror = |click: &mut Click| {
        click.pass(true);
        (0..4).for_each(|_| click.view([0.; 2], full));
        (0..16).for_each(|_| click.view([0.; 2], half));
    };
    assert_eq!(size(&mirror), Some([1920, 1080]));
}

#[test]
fn a_view_without_depth_is_no_view_of_the_scene() {
    let _turn = turn();
    let mut click = Click::new([1920, 1080], [1919, 0]).unwrap();
    click.view([0.; 2], [1888., 1062.]);
    click.pass(false);
    click.view([0.; 2], [1920., 1080.]);
    assert_eq!(click.spot([1920, 1080], 1), Some(Spot { size: [1888, 1062], texel: [1887, 0] }));
}

#[test]
fn the_first_barrier_of_a_texture_tells_its_state() {
    let call = [("depth", 1), ("colour", 0), ("depth", 2), ("colour", 2), ("shadow", 1)];
    let looks = std::cell::Cell::new(0);
    let texture = |(texture, _): &&(&'static str, u32)| {
        looks.set(looks.get() + 1);
        *texture
    };
    let first: Vec<_> = firsts(call.iter(), |(_, done)| *done > 0, texture).copied().collect();
    assert_eq!(first, [("depth", 1), ("shadow", 1)]);
    // Of what is not done nothing is asked: a call has hundreds of those.
    let many = std::iter::repeat_n(("colour", 0), 500).chain([("depth", 1)]).collect::<Vec<_>>();
    looks.set(0);
    assert_eq!(firsts(many.iter(), |(_, done)| *done > 0, texture).count(), 1);
    assert!(looks.get() <= 2 * many.len(), "{} looks", looks.get());
}

#[test]
fn a_view_known_too_late_is_a_guess_for_the_next_frame() {
    let _turn = turn();
    let (mut places, mut written) = (vec![0u32; Written::PLACES], Written::default());
    let new = || Click::new([1920, 1080], [960, 540]).unwrap_or_default();
    let mut frame = |mut click: Click, views: u32| {
        // SAFETY: as many places as asked for.
        unsafe { written.next(places.as_mut_ptr()) };
        let spot = click.spot([1920, 1080], 1)?;
        written.place(1, [1920, 1080], spot, Texel::Float)?;
        (0..views).for_each(|_| click.view([0.; 2], [1440., 810.]));
        Some((written.choose(&click), click))
    };
    let (why, click) = frame(new(), 9).unwrap_or_default();
    assert_eq!(why.as_deref(), Some("the view changed to 1440x810"));
    // A generated one between them tells nothing.
    let click = new().after(new().after(click));
    assert_eq!(frame(click, 9).map(|(why, _)| why), Some(None));
}

/// As the GPU does it.
///
/// # Safety
/// `at` has `PLACES`.
unsafe fn run(at: *mut u32, Place { room, last, number }: Place, depth: f32) {
    // SAFETY: as the caller says.
    unsafe {
        (room..room + Written::ROOM).for_each(|place| at.add(place).write(depth.to_bits()));
        at.add(last).write(number);
    }
}

#[test]
fn the_scene_is_the_largest_then_the_most_written() {
    let mut places = vec![0u32; Written::PLACES];
    let at = places.as_mut_ptr();
    let mut written = Written::default();
    let Some(click) = Click::new([1920, 1080], [0, 0]) else { panic!("click") };
    // SAFETY: as many places as asked for.
    unsafe {
        for _ in 0..2 {
            written.next(at);
            let mut put = |texture, size, depth: f32| {
                written.place(texture, size, Spot { size, texel: [0, 0] }, Texel::Float).map(|place| run(at, place, depth))
            };
            (0..3).for_each(|_| _ = put(1, [960, 540], 1.));
            (0..1).for_each(|_| _ = put(2, [1920, 1080], 2.));
            (0..2).for_each(|_| _ = put(3, [1920, 1080], 3.));
            (4..40).for_each(|texture| _ = put(texture, [1, 1], 4.));
            assert_eq!(put(40, [1, 1], 4.), None);
            assert_eq!(written.choose(&click), None);
            assert_eq!(written.scene(&click, at).map(|sample| (sample.depth, sample.net)), Some((3., vec![3.; SIDE * SIDE])));
        }
        // Both clicks have their own places, and each writing.
        assert_eq!(places.iter().filter(|&&bits| bits == 3f32.to_bits()).count(), 2 * 2 * Written::ROOM);
        written.next(at);
        let first = Place { room: 3 * Written::TURN + Written::MOST, last: 3 * Written::TURN, number: 0 };
        assert_eq!(written.place(1, [2, 2], Spot::default(), Texel::Float), Some(first));
        assert!(written.choose(&click).is_some());
        assert_eq!(written.place(1, [2, 2], Spot::default(), Texel::Float), None, "the frame has ended");
        assert_eq!(written.scene(&click, at), None);
    }
}

#[test]
fn a_depth_that_is_cleared_for_the_interface_is_read_as_it_was() {
    const SIZE: [u32; 2] = [1920, 1080];
    let mut places = vec![0u32; Written::PLACES];
    let at = places.as_mut_ptr();
    let mut written = Written::default();
    let Some(click) = Click::new(SIZE, [0, 0]) else { panic!("click") };
    // Each a texture and what was written to it. `order`: of the lists, as the GPU ran them.
    let mut seen = |writings: &[(u64, f32)], order: &[usize]| {
        // SAFETY: as many places as asked for.
        unsafe {
            written.next(at);
            let spot = Spot { size: SIZE, texel: [0, 0] };
            let rooms: Vec<_> = writings.iter().map(|&(texture, _)| written.place(texture, SIZE, spot, Texel::Float)).collect();
            assert_eq!(written.choose(&click), None);
            for &one in order {
                rooms[one].into_iter().for_each(|room| run(at, room, writings[one].1));
            }
            written.scene(&click, at).map(|sample| sample.depth)
        }
    };
    assert_eq!(seen(&[(1, 0.5), (1, 0.4), (1, 0.)], &[0, 1, 2]), Some(0.4));
    assert_eq!(seen(&[(1, 0.5), (1, 0.4), (1, 1.)], &[1, 0, 2]), Some(0.4), "of those before the last the one recorded last");
    assert_eq!(seen(&[(1, 0.5), (1, 0.4)], &[1, 0]), Some(0.5), "lists run in an order of their own");
    assert_eq!(seen(&[(1, 0.), (1, 0.)], &[0, 1]), Some(0.), "the sky");
    assert_eq!(seen(&[(1, 0.5), (1, 0.)], &[1]), Some(0.), "a list that never ran");
    assert_eq!(seen(&[(1, 0.5)], &[]), None);
    // Something else of the scene's size, written as often. Written less it is not asked.
    assert_eq!(seen(&[(2, 1.), (1, 0.5)], &[0, 1]), Some(0.5));
    assert_eq!(seen(&[(2, 0.25), (1, 0.), (1, 0.)], &[0, 1, 2]), Some(0.));
    // More than there are rooms.
    let many: Vec<_> = (0..40).map(|at| (1, at as f32 / 64.)).collect();
    assert_eq!(seen(&many, &(0..40).collect::<Vec<_>>()), Some(39. / 64.));
}

#[test]
fn a_frame_that_ended_on_the_way_to_the_slot_is_not_looked_at() {
    let _turn = turn();
    let slot = Slot::new();
    *slot.get() = Some(0);
    let watched = Watched::next(1);
    presented(true);
    slot.with(|seen| *seen += 1);
    let held = slot.get();
    slot.try_with(|seen| *seen += 10);
    drop(held);
    let late = || {
        presenting(1);
        Some(slot.get())
    };
    Slot::while_open(late, |seen| *seen += 100);
    assert_eq!(*slot.get(), Some(1));
    drop(watched);
}

#[test]
fn a_point_is_read_where_the_scene_shows_something_last() {
    const SIZE: [u32; 2] = [1920, 1080];
    let mut places = vec![0u32; Written::PLACES];
    let at = places.as_mut_ptr();
    let mut written = Written::default();
    let points = vec![[0, 0], [1919, 1079], [960, 540]];
    let Some(click) = Click::new(SIZE, [0, 0]).map(|click| click.asking(points)) else { panic!("click") };
    let spot = Spot { size: [960, 540], texel: [0, 0] };
    let words: Vec<_> = Written::copies(&click, spot).filter(|(.., count)| *count == 1).collect();
    assert_eq!(words, [(1, [0, 0], 1), (2, [959, 539], 1), (3, [480, 270], 1), (0, [0, 0], 1)]);
    // SAFETY: as many places as asked for.
    unsafe {
        written.next(at);
        // The second texture is as likely a scene as the first.
        for (texture, values) in [(1, [0.5, 0.25, 1.]), (1, [0.125, 0., 1.]), (2, [0.9; 3]), (2, [0.9; 3])] {
            let Some(place) = written.place(texture, SIZE, Spot { size: SIZE, texel: [0, 0] }, Texel::Float) else { panic!("place") };
            run(at, place, 0.75);
            (1..).zip(values).for_each(|(word, value): (_, f32)| at.add(place.room + word).write(value.to_bits()));
        }
        assert_eq!(written.choose(&click), None);
        let points = written.scene(&click, at).map(|sample| sample.points).unwrap_or_default();
        assert_eq!(points.iter().map(|(_, depth)| *depth).collect::<Vec<_>>(), [0.125, 0.25, 0.]);
        assert_eq!(points[2].0, [960.5 / 1920., 540.5 / 1080.]);
    }
}
