//! Host tests of the window list and the input router.

#[cfg(test)]
mod tests {
    use {
        compositor_core::{
            router::{Output, Routed, Router},
            windows::{MAX_WINDOWS, Rect, Window, Windows},
        },
        vesper_input_event::{
            record::{Event, KEY_DOWN, KEY_UP, Kind},
            usage::{code, generic_desktop, page},
        },
    };

    const LEFT: u32 = 0x0009_0001;
    const RIGHT: u32 = 0x0009_0002;
    const A: u32 = 0x0007_0004;

    fn window(id: u32, x: i32, y: i32, width: u32, height: u32) -> Window {
        Window {
            id,
            client: 1,
            rect: Rect {
                x,
                y,
                width,
                height,
            },
        }
    }

    /// 100x100 windows 1 and 2, overlapping at 50..100, on a 400x300 screen with
    /// the pointer at 200,150.
    fn router() -> Router {
        let mut router = Router::new(400, 300);
        assert!(router.windows_mut().add(window(1, 0, 0, 100, 100)));
        assert!(router.windows_mut().add(window(2, 50, 50, 100, 100)));
        router
    }

    fn key(code: u32, value: i32) -> Event {
        Event::new(5, 1, Kind::Key, code, value)
    }

    fn rel(usage: u16, value: i32) -> Event {
        Event::new(5, 1, Kind::Rel, code(page::GENERIC_DESKTOP, usage), value)
    }

    fn sync() -> Event {
        Event::sync(5, 1)
    }

    /// Feed `events` and a closing `Sync`; what the windows receive.
    fn frame(router: &mut Router, events: &[Event]) -> Vec<Routed> {
        let mut out = Output::new();
        for event in events {
            router.feed(event, &mut out);
        }
        router.feed(&sync(), &mut out);
        out.items().to_vec()
    }

    fn kinds(routed: &[Routed], window: u32) -> Vec<(Kind, u32, i32)> {
        routed
            .iter()
            .filter(|r| r.window == window)
            .map(|r| (r.event.kind, r.event.code, r.event.value))
            .collect()
    }

    fn x(value: i32) -> (Kind, u32, i32) {
        (
            Kind::Abs,
            code(page::GENERIC_DESKTOP, generic_desktop::X),
            value,
        )
    }

    fn y(value: i32) -> (Kind, u32, i32) {
        (
            Kind::Abs,
            code(page::GENERIC_DESKTOP, generic_desktop::Y),
            value,
        )
    }

    fn move_to(router: &mut Router, target_x: i32, target_y: i32) -> Vec<Routed> {
        let (px, py) = router.pointer();
        frame(
            router,
            &[
                rel(generic_desktop::X, target_x - px),
                rel(generic_desktop::Y, target_y - py),
            ],
        )
    }

    #[test]
    fn windows_stack_hit_test_raise_and_go_away() {
        let mut windows = Windows::new();
        assert!(windows.add(window(1, 0, 0, 100, 100)));
        assert!(windows.add(window(2, 50, 50, 100, 100)));
        assert!(!windows.add(window(2, 0, 0, 1, 1)), "ids are unique");
        assert_eq!(windows.top_at(75, 75), Some(2), "the later one is on top");
        assert_eq!(windows.top_at(10, 10), Some(1));
        assert_eq!(windows.top_at(149, 149), Some(2));
        assert_eq!(windows.top_at(150, 150), None, "the far edge is outside");
        assert_eq!(windows.top_at(-1, 0), None);
        assert!(windows.raise(1));
        assert_eq!(windows.top_at(75, 75), Some(1));
        assert!(windows.move_to(1, 200, 200));
        assert_eq!(windows.top_at(75, 75), Some(2));
        assert_eq!(windows.top_at(250, 250), Some(1));
        assert!(windows.remove(1));
        assert!(!windows.remove(1));
        assert_eq!(windows.len(), 1);
        let order: Vec<u32> = windows.bottom_up().map(|w| w.id).collect();
        assert_eq!(order, [2]);
    }

    #[test]
    fn the_window_table_has_a_limit() {
        let mut windows = Windows::new();
        for id in 0..u32::try_from(MAX_WINDOWS).unwrap() {
            assert!(windows.add(window(id, 0, 0, 1, 1)));
        }
        assert!(!windows.add(window(99, 0, 0, 1, 1)));
    }

    #[test]
    fn the_pointer_moves_by_deltas_and_stays_on_the_screen() {
        let mut router = router();
        assert_eq!(router.pointer(), (200, 150));
        frame(
            &mut router,
            &[rel(generic_desktop::X, 30), rel(generic_desktop::Y, -20)],
        );
        assert_eq!(router.pointer(), (230, 130));
        frame(
            &mut router,
            &[
                rel(generic_desktop::X, 5000),
                rel(generic_desktop::Y, -5000),
            ],
        );
        assert_eq!(router.pointer(), (399, 0));
        // Motion of one frame adds up.
        frame(
            &mut router,
            &[rel(generic_desktop::X, -10), rel(generic_desktop::X, -10)],
        );
        assert_eq!(router.pointer(), (379, 0));
    }

    #[test]
    fn entering_a_window_sends_enter_and_the_local_position() {
        let mut router = router();
        let sent = move_to(&mut router, 20, 30);
        assert_eq!(router.hover(), Some(1));
        assert_eq!(
            kinds(&sent, 1),
            [(Kind::Enter, 0, 0), x(20), y(30), (Kind::Sync, 0, 0)]
        );
        assert!(sent.iter().all(|r| r.event.subject == r.window));
        // Moving inside sends the position again.
        let sent = move_to(&mut router, 25, 35);
        assert_eq!(kinds(&sent, 1), [x(25), y(35), (Kind::Sync, 0, 0)]);
        // Crossing into the window on top leaves one and enters the other, in
        // the entered window's coordinates.
        let sent = move_to(&mut router, 60, 60);
        assert_eq!(router.hover(), Some(2));
        assert_eq!(kinds(&sent, 1), [(Kind::Leave, 0, 0), (Kind::Sync, 0, 0)]);
        assert_eq!(
            kinds(&sent, 2),
            [(Kind::Enter, 0, 0), x(10), y(10), (Kind::Sync, 0, 0)]
        );
        // Leaving every window.
        let sent = move_to(&mut router, 300, 250);
        assert_eq!(router.hover(), None);
        assert_eq!(kinds(&sent, 2), [(Kind::Leave, 0, 0), (Kind::Sync, 0, 0)]);
    }

    #[test]
    fn a_press_focuses_raises_and_grabs() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        let sent = frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        assert_eq!(router.focus(), Some(1));
        assert_eq!(
            kinds(&sent, 1),
            [
                (Kind::Focus, 0, 1),
                (Kind::Key, LEFT, KEY_DOWN),
                (Kind::Sync, 0, 0)
            ]
        );
        // The window pressed on is on top now: at 75,75 it wins over 2.
        assert_eq!(router.windows().top_at(75, 75), Some(1));
    }

    #[test]
    fn a_window_gaining_the_focus_hears_of_the_keys_already_held() {
        const LEFT_ALT: u32 = 0x0007_00e2;
        let mut router = router();
        // The keyboard and mouse, device 1: the router follows what it holds.
        frame(&mut router, &[Event::new(1, 1, Kind::DeviceAdded, 0, 0)]);
        move_to(&mut router, 20, 20);
        // Alt goes down with no window focused: nobody receives it.
        let sent = frame(&mut router, &[key(LEFT_ALT, KEY_DOWN)]);
        assert!(kinds(&sent, 1).is_empty());
        // The click that focuses window 1 tells it Alt is held.
        let sent = frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        assert_eq!(
            kinds(&sent, 1),
            [
                (Kind::Focus, 0, 1),
                (Kind::Key, LEFT_ALT, KEY_DOWN),
                (Kind::Key, LEFT, KEY_DOWN),
                (Kind::Sync, 0, 0)
            ],
            "held keys, not the buttons, follow the focus"
        );
    }

    #[test]
    fn the_grab_keeps_pointer_events_with_the_window_pressed_on() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        // Drag across window 2 and out of the screen's windows entirely.
        let sent = move_to(&mut router, 120, 120);
        assert_eq!(router.hover(), Some(1), "the grab holds");
        assert_eq!(kinds(&sent, 1), [x(120), y(120), (Kind::Sync, 0, 0)]);
        assert!(kinds(&sent, 2).is_empty());
        // A second button is the grab's too.
        let sent = frame(&mut router, &[key(RIGHT, KEY_DOWN)]);
        assert_eq!(
            kinds(&sent, 1),
            [(Kind::Key, RIGHT, KEY_DOWN), (Kind::Sync, 0, 0)]
        );
        // Releasing one button keeps the grab; releasing the last ends it and
        // the pointer's events go to what is under it.
        frame(&mut router, &[key(LEFT, KEY_UP)]);
        assert_eq!(router.hover(), Some(1));
        let sent = frame(&mut router, &[key(RIGHT, KEY_UP)]);
        assert_eq!(
            kinds(&sent, 1),
            [
                (Kind::Key, RIGHT, KEY_UP),
                (Kind::Leave, 0, 0),
                (Kind::Sync, 0, 0)
            ]
        );
        assert_eq!(router.hover(), Some(2), "window 2 is under 120,120");
        assert_eq!(
            kinds(&sent, 2),
            [(Kind::Enter, 0, 0), x(70), y(70), (Kind::Sync, 0, 0)]
        );
    }

    #[test]
    fn a_press_on_the_background_takes_the_focus_away() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        frame(&mut router, &[key(LEFT, KEY_UP)]);
        move_to(&mut router, 300, 250);
        let sent = frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        assert_eq!(router.focus(), None);
        assert_eq!(kinds(&sent, 1), [(Kind::Focus, 0, 0), (Kind::Sync, 0, 0)]);
        frame(&mut router, &[key(LEFT, KEY_UP)]);
    }

    #[test]
    fn focus_moves_from_one_window_to_another() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        frame(&mut router, &[key(LEFT, KEY_UP)]);
        move_to(&mut router, 120, 120);
        let sent = frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        assert_eq!(router.focus(), Some(2));
        assert_eq!(kinds(&sent, 1), [(Kind::Focus, 0, 0), (Kind::Sync, 0, 0)]);
        assert_eq!(
            kinds(&sent, 2),
            [
                (Kind::Focus, 0, 1),
                (Kind::Key, LEFT, KEY_DOWN),
                (Kind::Sync, 0, 0)
            ]
        );
    }

    #[test]
    fn keys_go_to_the_focused_window_and_are_counted_when_there_is_none() {
        let mut router = router();
        let sent = frame(&mut router, &[key(A, KEY_DOWN)]);
        assert!(sent.is_empty());
        assert_eq!(router.counters().unrouted, 1);
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        frame(&mut router, &[key(LEFT, KEY_UP)]);
        // The pointer is elsewhere: keys still go to the focus.
        move_to(&mut router, 300, 250);
        let sent = frame(&mut router, &[key(A, KEY_DOWN), key(A, KEY_UP)]);
        assert_eq!(
            kinds(&sent, 1),
            [
                (Kind::Key, A, KEY_DOWN),
                (Kind::Key, A, KEY_UP),
                (Kind::Sync, 0, 0)
            ]
        );
    }

    #[test]
    fn the_wheel_goes_to_the_window_under_the_pointer() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        let sent = frame(&mut router, &[rel(generic_desktop::WHEEL, -3)]);
        assert_eq!(
            kinds(&sent, 1),
            [
                (
                    Kind::Rel,
                    code(page::GENERIC_DESKTOP, generic_desktop::WHEEL),
                    -3
                ),
                (Kind::Sync, 0, 0)
            ]
        );
    }

    #[test]
    fn a_frame_with_motion_and_a_press_presses_at_the_new_position() {
        let mut router = router();
        let sent = frame(
            &mut router,
            &[
                key(LEFT, KEY_DOWN),
                rel(generic_desktop::X, -180),
                rel(generic_desktop::Y, -130),
            ],
        );
        assert_eq!(router.pointer(), (20, 20));
        assert_eq!(router.focus(), Some(1));
        assert_eq!(
            kinds(&sent, 1),
            [
                (Kind::Enter, 0, 0),
                x(20),
                y(20),
                (Kind::Focus, 0, 1),
                (Kind::Key, LEFT, KEY_DOWN),
                (Kind::Sync, 0, 0)
            ]
        );
    }

    #[test]
    fn a_device_that_goes_away_releases_what_it_held() {
        let mut router = router();
        let mut out = Output::new();
        router.feed(&Event::new(1, 1, Kind::DeviceAdded, 0, 0), &mut out);
        router.feed(&sync(), &mut out);
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        frame(&mut router, &[key(A, KEY_DOWN)]);
        out.clear();
        router.feed(&Event::new(9, 1, Kind::DeviceRemoved, 0, 0), &mut out);
        router.feed(&sync(), &mut out);
        let sent = out.items().to_vec();
        let released: Vec<(Kind, u32, i32)> = kinds(&sent, 1)
            .into_iter()
            .filter(|(kind, ..)| *kind == Kind::Key)
            .collect();
        assert_eq!(
            released,
            [(Kind::Key, A, KEY_UP), (Kind::Key, LEFT, KEY_UP)]
        );
        // The pointer button is up: the grab ended.
        move_to(&mut router, 300, 250);
        assert_eq!(router.hover(), None);
    }

    #[test]
    fn dropped_records_mark_the_router_until_a_snapshot_replaces_the_state() {
        let mut router = router();
        let mut out = Output::new();
        router.feed(&Event::new(1, 1, Kind::DeviceAdded, 0, 0), &mut out);
        router.feed(&sync(), &mut out);
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        frame(&mut router, &[key(A, KEY_DOWN)]);
        router.feed(&Event::new(2, 0, Kind::Dropped, 0, 0), &mut out);
        assert!(router.is_stale());
        // The snapshot says A is up and the left button is still down.
        out.clear();
        router.resync(1, &[key(LEFT, KEY_DOWN), sync()], &mut out);
        assert!(!router.is_stale());
        let sent = out.items().to_vec();
        assert_eq!(
            kinds(&sent, 1),
            [(Kind::Key, A, KEY_UP), (Kind::Sync, 0, 0)],
            "the key the snapshot does not hold is released"
        );
    }

    #[test]
    fn a_resync_presses_a_key_pressed_in_the_lost_records() {
        const UP: u32 = 0x0007_0052;
        let mut router = router();
        let mut out = Output::new();
        router.feed(&Event::new(1, 1, Kind::DeviceAdded, 0, 0), &mut out);
        router.feed(&sync(), &mut out);
        move_to(&mut router, 20, 20);
        // Window 1 has the focus; A is held when records are lost.
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        frame(&mut router, &[key(LEFT, KEY_UP)]);
        frame(&mut router, &[key(A, KEY_DOWN)]);
        router.feed(&Event::new(2, 0, Kind::Dropped, 0, 0), &mut out);
        // Up went down in the lost records and is still held; A stays held.
        out.clear();
        router.resync(1, &[key(A, KEY_DOWN), key(UP, KEY_DOWN), sync()], &mut out);
        assert_eq!(
            kinds(out.items(), 1),
            [(Kind::Key, UP, KEY_DOWN), (Kind::Sync, 0, 0)],
            "the held key the window never saw go down is pressed, A is not pressed again"
        );
        // Its release reaches the window as usual.
        let sent = frame(&mut router, &[key(UP, KEY_UP)]);
        assert_eq!(
            kinds(&sent, 1),
            [(Kind::Key, UP, KEY_UP), (Kind::Sync, 0, 0)]
        );
    }

    #[test]
    fn a_window_that_went_away_gets_nothing_and_loses_focus() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        frame(&mut router, &[key(LEFT, KEY_DOWN)]);
        router.forget_window(1);
        assert_eq!(router.focus(), None);
        assert_eq!(router.hover(), None);
        let sent = frame(&mut router, &[key(LEFT, KEY_UP), key(A, KEY_DOWN)]);
        assert!(sent.is_empty());
    }

    #[test]
    fn repeats_and_unknown_pages_change_nothing() {
        let mut router = router();
        move_to(&mut router, 20, 20);
        let sent = frame(&mut router, &[key(LEFT, 2)]);
        assert!(sent.is_empty(), "a repeat of a button is not a press");
        assert_eq!(router.focus(), None);
    }
}

#[cfg(test)]
mod drawing {
    use compositor_core::{
        blit::{
            Canvas, Format, Layer, blend, blend_row, compose, convert_row, present, rgb565,
            swap_red_blue,
        },
        cursor,
        damage::{Damage, MAX_DAMAGE},
        windows::Rect,
    };

    const OPAQUE_RED: u32 = 0xffff_0000;
    const BACKGROUND: u32 = 0xff10_2030;

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn rectangles_intersect_union_and_touch() {
        let a = rect(0, 0, 10, 10);
        let b = rect(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Some(rect(5, 5, 5, 5)));
        assert_eq!(
            a.intersect(&rect(10, 0, 5, 5)),
            None,
            "edges do not overlap"
        );
        assert!(a.touches(&rect(10, 0, 5, 5)), "edges touch");
        assert!(!a.touches(&rect(11, 0, 5, 5)));
        assert_eq!(a.union(&b), rect(0, 0, 15, 15));
        assert_eq!(
            a.union(&rect(0, 0, 0, 7)),
            a,
            "an empty rectangle adds nothing"
        );
        assert_eq!(a.intersect(&rect(-5, -5, 7, 7)), Some(rect(0, 0, 2, 2)));
    }

    #[test]
    fn damage_merges_what_touches() {
        let mut damage = Damage::new();
        damage.add(rect(0, 0, 10, 10));
        damage.add(rect(100, 100, 5, 5));
        assert_eq!(damage.rects().len(), 2);
        damage.add(rect(8, 8, 10, 10));
        assert_eq!(damage.rects().len(), 2);
        assert!(damage.rects().contains(&rect(0, 0, 18, 18)));
        // A rectangle that bridges both merges them into one.
        damage.add(rect(10, 10, 92, 92));
        assert_eq!(damage.rects(), &[rect(0, 0, 105, 105)]);
        damage.add(rect(0, 0, 0, 5));
        assert_eq!(damage.rects().len(), 1, "an empty rectangle is no damage");
        damage.clear();
        assert!(damage.is_empty());
    }

    #[test]
    fn damage_overflow_becomes_the_bounding_box() {
        let mut damage = Damage::new();
        for index in 0..MAX_DAMAGE {
            damage.add(rect(i32::try_from(index).expect("a few") * 20, 0, 5, 5));
        }
        assert_eq!(damage.rects().len(), MAX_DAMAGE);
        damage.add(rect(0, 500, 5, 5));
        assert_eq!(damage.rects().len(), 1);
        assert_eq!(damage.rects()[0], rect(0, 0, 145, 505));
    }

    #[test]
    fn blending_follows_premultiplied_alpha() {
        assert_eq!(blend(OPAQUE_RED, BACKGROUND), OPAQUE_RED);
        assert_eq!(blend(0, BACKGROUND), BACKGROUND);
        // Half transparent white over black is half white.
        assert_eq!(blend(0x8080_8080, 0xff00_0000), 0xff80_8080);
        // Half transparent black (all channels zero) halves the destination.
        assert_eq!(blend(0x8000_0000, 0xffff_ffff), 0xff7f_7f7f);
    }

    fn canvas(pixels: &mut [u32], width: u32, height: u32) -> Canvas<'_> {
        Canvas {
            pixels,
            pitch: width as usize,
            width,
            height,
        }
    }

    #[test]
    fn compose_clips_to_the_damage_and_stacks_layers() {
        let mut pixels = [0_u32; 20 * 10];
        let mut canvas = canvas(&mut pixels, 20, 10);
        let lower = [OPAQUE_RED; 8 * 6];
        let upper = [0xff00_ff00_u32; 4 * 4];
        let layers = [
            Layer {
                rect: rect(2, 2, 8, 6),
                pixels: &lower,
                pitch: 8,
            },
            Layer {
                rect: rect(6, 4, 4, 4),
                pixels: &upper,
                pitch: 4,
            },
        ];
        compose(&mut canvas, &rect(0, 0, 12, 5), BACKGROUND, &layers, None);
        let at = |x: usize, y: usize| canvas.pixels[y * 20 + x];
        assert_eq!(at(0, 0), BACKGROUND);
        assert_eq!(at(2, 2), OPAQUE_RED);
        assert_eq!(at(9, 3), OPAQUE_RED);
        assert_eq!(at(6, 4), 0xff00_ff00, "the upper layer covers the lower");
        assert_eq!(at(10, 3), BACKGROUND, "right of the lower layer");
        assert_eq!(at(2, 5), 0, "outside the damage nothing is drawn");
        assert_eq!(at(15, 0), 0, "outside the damage nothing is drawn");
    }

    #[test]
    fn a_layer_that_hangs_off_the_screen_is_clipped() {
        let mut pixels = [0_u32; 10 * 10];
        let mut canvas = canvas(&mut pixels, 10, 10);
        let layer_pixels = [OPAQUE_RED; 6 * 6];
        let layers = [Layer {
            rect: rect(-3, -3, 6, 6),
            pixels: &layer_pixels,
            pitch: 6,
        }];
        compose(
            &mut canvas,
            &rect(-50, -50, 200, 200),
            BACKGROUND,
            &layers,
            None,
        );
        assert_eq!(canvas.pixels.len(), 100);
        assert_eq!(canvas.pixels[0], OPAQUE_RED);
        assert_eq!(canvas.pixels[2 * 10 + 2], OPAQUE_RED);
        assert_eq!(canvas.pixels[3], BACKGROUND);
        assert_eq!(canvas.pixels[3 * 10], BACKGROUND);
    }

    #[test]
    fn the_cursor_is_brightest_on_its_outline_and_darker_inside() {
        // The sum of the colour channels, a stand-in for brightness.
        let light = |pixel: u32| (pixel >> 16 & 0xff) + (pixel >> 8 & 0xff) + (pixel & 0xff);
        // Screen pixels: the art is drawn doubled.
        let outline = cursor::pixel(0, 5);
        let inside = cursor::pixel(2, 5);
        let deeper = cursor::pixel(6, 18);
        assert_eq!(
            cursor::pixel(1, 5),
            outline,
            "each art pixel covers two by two"
        );
        assert_eq!(outline >> 24, 0xff, "opaque");
        assert!(light(outline) > light(inside), "the outline is brightest");
        assert!(light(inside) > light(deeper), "darker towards the middle");
        // Yellow hues: red and green over blue.
        for pixel in [outline, inside, deeper] {
            assert!(pixel >> 16 & 0xff > pixel & 0xff && pixel >> 8 & 0xff > pixel & 0xff);
        }
        assert_eq!(cursor::pixel(17, 0), 0, "outside the arrow");
    }

    #[test]
    fn the_cursor_is_drawn_last_and_clipped() {
        let mut pixels = [0_u32; 30 * 30];
        let mut canvas = canvas(&mut pixels, 30, 30);
        let layer_pixels = [OPAQUE_RED; 30 * 30];
        let layers = [Layer {
            rect: rect(0, 0, 30, 30),
            pixels: &layer_pixels,
            pitch: 30,
        }];
        let everything = rect(0, 0, 30, 30);
        compose(&mut canvas, &everything, BACKGROUND, &layers, Some((5, 5)));
        assert_eq!(canvas.pixels.len(), 900);
        assert_eq!(
            canvas.pixels[5 * 30 + 5],
            cursor::pixel(0, 0),
            "the hot spot"
        );
        assert_eq!(
            canvas.pixels[(5 + 3) * 30 + 5 + 1],
            cursor::pixel(1, 3),
            "inside the arrow"
        );
        assert_eq!(
            canvas.pixels[5 * 30 + 5 + 4],
            OPAQUE_RED,
            "beside the arrow"
        );
        // A cursor half off the screen draws what shows, and one wholly off
        // draws nothing.
        compose(
            &mut canvas,
            &everything,
            BACKGROUND,
            &layers,
            Some((-6, 28)),
        );
        compose(
            &mut canvas,
            &everything,
            BACKGROUND,
            &layers,
            Some((100, 100)),
        );
        assert_eq!(canvas.pixels[0], OPAQUE_RED);
        assert_eq!(cursor::pixel(40, 40), 0);
    }

    #[test]
    fn a_surface_takes_whole_2_mib_frames() {
        use compositor_core::surface::{MAX_FRAMES, frames, pitch_bytes};
        assert_eq!(pitch_bytes(1000), 4000);
        // 1000 x 500 x 4 = 2,000,000 bytes fit one Frame of 2,097,152.
        assert_eq!(frames(1000, 500), Some(1));
        // 3 MiB takes two.
        assert_eq!(frames(1024, 768), Some(2));
        assert_eq!(frames(1024, 512), Some(1));
        assert_eq!(frames(1024, 513), Some(2));
        assert_eq!(frames(0, 10), None);
        assert_eq!(frames(10, 0), None);
        // The largest surface is MAX_FRAMES Frames; one pixel more is refused.
        assert_eq!(frames(2048, 2048), Some(MAX_FRAMES));
        assert_eq!(frames(2048, 2049), None);
        assert_eq!(frames(u32::MAX, u32::MAX), None);
    }

    /// The 32-bit words of `bytes`, as a little-endian output holds them.
    fn words(bytes: &[u8]) -> Vec<u32> {
        bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect()
    }

    #[test]
    fn present_copies_only_the_area() {
        let mut pixels = [7_u32; 8 * 4];
        let canvas = canvas(&mut pixels, 8, 4);
        // The display has a wider pitch than the canvas: 10 pixels a row.
        let mut display = [0_u8; 10 * 4 * 4];
        present(
            &canvas,
            Format::Xrgb8888,
            &mut display,
            40,
            Format::Xrgb8888,
            &rect(2, 1, 3, 2),
        );
        let display = words(&display);
        let copied = display.iter().filter(|&&pixel| pixel == 7).count();
        assert_eq!(copied, 6);
        assert_eq!(display.len(), 40);
        assert_eq!(display[10 + 2], 7);
        assert_eq!(display[2 * 10 + 4], 7);
        assert_eq!(display[10 + 5], 0);
        assert_eq!(display[0], 0);
    }

    #[test]
    fn a_short_output_loses_only_the_rows_past_its_end() {
        let mut pixels = [7_u32; 4 * 4];
        let canvas = canvas(&mut pixels, 4, 4);
        // Room for two rows and a half.
        let mut display = [0_u8; 4 * 4 * 2 + 8];
        present(
            &canvas,
            Format::Xrgb8888,
            &mut display,
            16,
            Format::Xrgb8888,
            &canvas.bounds(),
        );
        let display = words(&display);
        assert!(display[..8].iter().all(|&pixel| pixel == 7));
        assert_eq!(
            &display[8..],
            &[0, 0],
            "a row that does not fit is left out"
        );
    }

    #[test]
    fn conversion_swaps_red_and_blue_between_32_bit_formats() {
        assert_eq!(swap_red_blue(0xff11_2233), 0xff33_2211);
        assert_eq!(swap_red_blue(swap_red_blue(0x8012_3456)), 0x8012_3456);
        let row = [0xff11_2233_u32, 0x0000_00ff];
        let mut same = [0_u8; 8];
        convert_row(&row, Format::Xbgr8888, &mut same, Format::Xbgr8888);
        assert_eq!(words(&same), row, "the same format is a copy");
        let mut swapped = [0_u8; 8];
        convert_row(&row, Format::Xrgb8888, &mut swapped, Format::Xbgr8888);
        assert_eq!(words(&swapped), [0xff33_2211, 0x00ff_0000]);
    }

    #[test]
    fn conversion_to_rgb565_keeps_the_top_bits_high_byte_first() {
        // xrgb8888: red in bits 16..24.
        assert_eq!(rgb565(0xffff_0000, Format::Xrgb8888), 0xf800, "red");
        assert_eq!(rgb565(0xff00_ff00, Format::Xrgb8888), 0x07e0, "green");
        assert_eq!(rgb565(0xff00_00ff, Format::Xrgb8888), 0x001f, "blue");
        assert_eq!(rgb565(0xffff_ffff, Format::Xrgb8888), 0xffff, "white");
        // xbgr8888: red in the lowest byte.
        assert_eq!(rgb565(0xff00_00ff, Format::Xbgr8888), 0xf800, "red");
        // The low bits are dropped: 7 of red and blue, 3 of green.
        assert_eq!(rgb565(0xff07_0307, Format::Xrgb8888), 0);
        assert_eq!(rgb565(0xff08_0408, Format::Xrgb8888), 0x0821);
        let row = [0xffff_0000_u32, 0xff00_00ff];
        let mut bytes = [0_u8; 4];
        convert_row(&row, Format::Xrgb8888, &mut bytes, Format::Rgb565Be);
        assert_eq!(bytes, [0xf8, 0x00, 0x00, 0x1f], "big-endian");
        convert_row(&row, Format::Xrgb8888, &mut bytes, Format::Rgb565);
        assert_eq!(bytes, [0x00, 0xf8, 0x1f, 0x00], "little-endian");
        // From an xbgr8888 canvas, red is in the lowest byte.
        convert_row(
            &[0xff00_00ff],
            Format::Xbgr8888,
            &mut bytes[..2],
            Format::Rgb565,
        );
        assert_eq!(bytes[..2], [0x00, 0xf8], "little-endian red from xbgr8888");
    }

    #[test]
    fn present_to_rgb565_uses_the_output_pitch_in_bytes() {
        let mut pixels = [0xffff_ffff_u32; 4 * 2];
        let canvas = canvas(&mut pixels, 4, 2);
        // Six pixels of two bytes a row.
        let mut display = [0_u8; 12 * 2];
        present(
            &canvas,
            Format::Xrgb8888,
            &mut display,
            12,
            Format::Rgb565Be,
            &rect(1, 1, 2, 1),
        );
        assert_eq!(&display[..14], &[0; 14]);
        assert_eq!(&display[14..18], &[0xff; 4]);
        assert_eq!(&display[18..], &[0; 6]);
    }

    #[test]
    fn a_row_of_blends_is_the_blend_of_each_pixel() {
        let sources = [
            0xff12_3456_u32,
            0,
            0x8080_8080,
            0x8000_0000,
            0x4010_2030,
            // Not premultiplied, but transparent: the destination stays.
            0x00ff_ffff,
        ];
        let destinations = [
            0xff00_0000_u32,
            BACKGROUND,
            0xff00_0000,
            0xffff_ffff,
            BACKGROUND,
            BACKGROUND,
        ];
        let mut row = destinations;
        blend_row(&mut row, &sources);
        for ((&blended, &source), &destination) in row.iter().zip(&sources).zip(&destinations) {
            assert_eq!(blended, blend(source, destination));
        }
        assert_eq!(row[5], BACKGROUND, "a transparent pixel adds nothing");
    }

    #[test]
    fn a_layer_shorter_than_its_rectangle_draws_the_rows_it_has() {
        let mut pixels = [0_u32; 4 * 4];
        let mut canvas = canvas(&mut pixels, 4, 4);
        // Two rows of a 4 by 4 window.
        let layer_pixels = [OPAQUE_RED; 4 * 2];
        let layers = [Layer {
            rect: rect(0, 0, 4, 4),
            pixels: &layer_pixels,
            pitch: 4,
        }];
        compose(&mut canvas, &rect(0, 0, 4, 4), BACKGROUND, &layers, None);
        assert!(canvas.pixels[..8].iter().all(|&pixel| pixel == OPAQUE_RED));
        assert!(canvas.pixels[8..].iter().all(|&pixel| pixel == BACKGROUND));
    }
}

/// Host tests of focus on window creation, the client's state snapshot and the
/// client event channel with its drop-newest policy.
#[cfg(test)]
mod client_events {
    use {
        compositor_core::{
            events::{
                BUFFER_BYTES, BUFFERS, EventChannel, Outbox, Receiver, client_records, data_area,
                deliver,
            },
            router::{Output, Routed, Router},
            windows::{Rect, Window},
        },
        libio_channel::{NoEvent, Unwaitable, WaitError},
        vesper_input_event::{
            record::{EVENT_SIZE, Event, KEY_DOWN, KEY_UP, Kind},
            usage::{code, generic_desktop, page},
        },
    };

    const LEFT: u32 = 0x0009_0001;
    const A: u32 = 0x0007_0004;

    fn window(id: u32, client: u32, x: i32, y: i32) -> Window {
        Window {
            id,
            client,
            rect: Rect {
                x,
                y,
                width: 100,
                height: 100,
            },
        }
    }

    fn frame(router: &mut Router, events: &[Event]) -> Vec<Routed> {
        let mut out = Output::new();
        for event in events {
            router.feed(event, &mut out);
        }
        router.feed(&Event::sync(5, 1), &mut out);
        out.items().to_vec()
    }

    fn kinds(routed: &[Routed], window: u32) -> Vec<(Kind, u32, i32)> {
        routed
            .iter()
            .filter(|r| r.window == window)
            .map(|r| (r.event.kind, r.event.code, r.event.value))
            .collect()
    }

    /// Pointer motion by `dx`, `dy`.
    fn motion(dx: i32, dy: i32) -> [Event; 2] {
        let axis =
            |usage, value| Event::new(5, 1, Kind::Rel, code(page::GENERIC_DESKTOP, usage), value);
        [axis(generic_desktop::X, dx), axis(generic_desktop::Y, dy)]
    }

    /// A router with the keyboard as device 1 and windows 1 (client 1, at
    /// 0,0) and 2 (client 2, at 200,0) on a 400x300 screen.
    fn router() -> Router {
        let mut router = Router::new(400, 300);
        let mut out = Output::new();
        router.feed(&Event::new(0, 1, Kind::DeviceAdded, 0, 0), &mut out);
        router.feed(&Event::sync(0, 1), &mut out);
        assert!(router.windows_mut().add(window(1, 1, 0, 0)));
        assert!(router.windows_mut().add(window(2, 2, 200, 0)));
        router
    }

    #[test]
    fn a_new_window_gets_the_focus() {
        let mut router = router();
        let mut out = Output::new();
        router.focus_window(1, 7, &mut out);
        assert_eq!(router.focus(), Some(1));
        assert_eq!(
            kinds(out.items(), 1),
            [(Kind::Focus, 0, 1), (Kind::Sync, 0, 0)]
        );
        // The next window takes it: the old one hears it lost it.
        out.clear();
        router.focus_window(2, 8, &mut out);
        assert_eq!(router.focus(), Some(2));
        assert_eq!(
            kinds(out.items(), 1),
            [(Kind::Focus, 0, 0), (Kind::Sync, 0, 0)]
        );
        assert_eq!(
            kinds(out.items(), 2),
            [(Kind::Focus, 0, 1), (Kind::Sync, 0, 0)]
        );
        assert!(out.items().iter().all(|r| r.event.subject == r.window));
        // Keys go to it.
        let sent = frame(&mut router, &[Event::new(9, 1, Kind::Key, A, KEY_DOWN)]);
        assert_eq!(
            kinds(&sent, 2),
            [(Kind::Key, A, KEY_DOWN), (Kind::Sync, 0, 0)]
        );
        // Focusing the focused window, or one that is not there, sends nothing.
        out.clear();
        router.focus_window(2, 10, &mut out);
        router.focus_window(9, 10, &mut out);
        assert!(out.items().is_empty());
        assert_eq!(router.focus(), Some(2));
    }

    #[test]
    fn a_click_still_moves_the_focus_from_a_new_window() {
        let mut router = router();
        let mut out = Output::new();
        router.focus_window(2, 7, &mut out);
        // The pointer starts at 200,150, outside both; go to window 1 and press.
        frame(&mut router, &motion(-150, -100));
        let sent = frame(&mut router, &[Event::new(5, 1, Kind::Key, LEFT, KEY_DOWN)]);
        assert_eq!(router.focus(), Some(1));
        assert_eq!(kinds(&sent, 2), [(Kind::Focus, 0, 0), (Kind::Sync, 0, 0)]);
        assert_eq!(kinds(&sent, 1)[0], (Kind::Focus, 0, 1));
    }

    /// `window_activation_v1`'s `raise` and `focus` each change one thing
    /// (UI-COMPOSITOR-13): raising leaves the focus, focusing leaves the
    /// order; `activate` does both.
    #[test]
    fn raising_and_focusing_are_separate() {
        let mut router = router();
        let order = |router: &Router| -> Vec<u32> {
            router
                .windows()
                .bottom_up()
                .map(|window| window.id)
                .collect()
        };
        let mut out = Output::new();
        router.focus_window(2, 7, &mut out);
        assert_eq!(order(&router), [1, 2]);
        // Focusing the lower window keeps it below.
        router.focus_window(1, 8, &mut out);
        assert_eq!(router.focus(), Some(1));
        assert_eq!(order(&router), [1, 2]);
        // Raising the other one keeps the focus where it is.
        out.clear();
        assert!(router.windows_mut().raise(2));
        assert_eq!(router.focus(), Some(1));
        assert_eq!(order(&router), [1, 2]);
        assert!(router.windows_mut().raise(1));
        assert_eq!(order(&router), [2, 1]);
        assert_eq!(router.focus(), Some(1));
        assert!(out.items().is_empty(), "raising sends nothing");
    }

    #[test]
    fn a_snapshot_rebuilds_focus_keys_and_pointer_for_one_client() {
        let mut router = router();
        let mut out = Output::new();
        router.focus_window(1, 7, &mut out);
        // Into window 1 at 50,50, a key held and the left button held.
        let [dx, dy] = motion(-150, -100);
        frame(
            &mut router,
            &[
                dx,
                dy,
                Event::new(5, 1, Kind::Key, A, KEY_DOWN),
                Event::new(5, 1, Kind::Key, LEFT, KEY_DOWN),
            ],
        );
        let mut records = [Event::sync(0, 0); 16];
        let count = router.snapshot(1, 3, &mut records);
        let got: Vec<(u32, Kind, u32, i32)> = records[..count]
            .iter()
            .map(|event| (event.subject, event.kind, event.code, event.value))
            .collect();
        let x = code(page::GENERIC_DESKTOP, generic_desktop::X);
        let y = code(page::GENERIC_DESKTOP, generic_desktop::Y);
        assert_eq!(
            got,
            [
                (1, Kind::Focus, 0, 1),
                (1, Kind::Key, A, KEY_DOWN),
                (1, Kind::Enter, 0, 0),
                (1, Kind::Abs, x, 50),
                (1, Kind::Abs, y, 50),
                (1, Kind::Key, LEFT, KEY_DOWN),
                (1, Kind::Sync, 0, 0),
            ]
        );
        // The other client has nothing to rebuild.
        assert_eq!(router.snapshot(2, 3, &mut records), 0);
        // Records past the slice are left out.
        assert_eq!(router.snapshot(1, 3, &mut records[..2]), 2);
    }

    #[test]
    fn a_client_receives_only_its_own_windows() {
        let routed = [
            Routed {
                window: 1,
                event: Event::new(1, 1, Kind::Focus, 0, 0),
            },
            Routed {
                window: 1,
                event: Event::sync(1, 1),
            },
            Routed {
                window: 2,
                event: Event::new(1, 2, Kind::Focus, 0, 1),
            },
            Routed {
                window: 2,
                event: Event::sync(1, 2),
            },
            // A window that went away gets nothing.
            Routed {
                window: 9,
                event: Event::sync(1, 9),
            },
        ];
        let records: Vec<Event> = client_records(&routed, router().windows(), 2).collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].kind, Kind::Focus);
        assert_eq!(records[0].subject, 2);
        assert_eq!(records[1].kind, Kind::Sync);
    }

    #[test]
    fn an_outbox_drops_the_newest_and_marks_the_next_delivery() {
        let mut outbox = Outbox::new();
        // Two records fit a buffer of 1024 bytes, with no marker.
        assert_eq!(outbox.admit(2, 2, Some(1024)), Some(None));
        assert!(!outbox.missed());
        // No buffer posted: dropped.
        assert_eq!(outbox.admit(2, 3, None), None);
        assert!(outbox.missed());
        // A buffer too small for the delivery: dropped too.
        assert_eq!(outbox.admit(2, 4, Some(24)), None);
        assert_eq!(outbox.dropped(), 2);
        // The next delivery that fits starts with one `Dropped`, stamped.
        let marker = outbox.admit(2, 5, Some(1024)).unwrap().unwrap();
        assert_eq!(
            (marker.kind, marker.subject, marker.timestamp),
            (Kind::Dropped, 0, 5)
        );
        assert!(!outbox.missed());
        assert_eq!(outbox.admit(2, 6, Some(1024)), Some(None), "once");
        // The marker counts toward the size: it must fit with the records.
        assert_eq!(outbox.admit(2, 7, None), None);
        assert_eq!(outbox.admit(2, 8, Some(2 * EVENT_SIZE as u64)), None);
        assert_eq!(
            outbox
                .admit(2, 9, Some(3 * EVENT_SIZE as u64))
                .map(|marker| marker.is_some()),
            Some(true)
        );
        assert_eq!(outbox.dropped(), 4);
    }

    /// A control page and the data page after it, as Kickstart maps them.
    #[repr(C, align(4096))]
    struct Pages([u8; 8192]);

    #[test]
    fn deliveries_reach_the_receiver_and_a_full_channel_drops_the_newest() {
        let pages = Box::new(Pages([0; 8192]));
        let control = (&raw const pages.0).expose_provenance() as u64;
        // SAFETY: the pages are zeroed, aligned and live until the end of the test.
        let channel = unsafe { EventChannel::at(control) };
        let data = data_area(control);
        // SAFETY: the data page is readable for the receiver's life.
        let mut receiver = unsafe { Receiver::new(channel, data, NoEvent) };
        let mut outbox = Outbox::new();
        let key = |stamp: u64, value: i32| {
            [
                Event::new(stamp, 1, Kind::Key, A, value),
                Event::sync(stamp, 1),
            ]
        };
        let send = |outbox: &mut Outbox, records: &[Event], stamp: u64| {
            // SAFETY: the data page is mapped read/write.
            unsafe {
                deliver(
                    channel,
                    data,
                    NoEvent,
                    outbox,
                    records.iter().copied(),
                    stamp,
                )
            }
        };
        // Every posted buffer takes one delivery; the one after them is dropped.
        for stamp in 0..BUFFERS {
            assert!(send(&mut outbox, &key(stamp, KEY_DOWN), stamp));
        }
        assert!(!send(&mut outbox, &key(99, KEY_UP), 99));
        assert_eq!(outbox.dropped(), 1);
        // Nothing for a client is no delivery and loses nothing.
        assert!(send(&mut outbox, &[], 100));
        assert_eq!(outbox.dropped(), 1);

        let delivered: Vec<(u64, Kind)> = core::iter::from_fn(|| receiver.next_event())
            .map(|event| (event.timestamp, event.kind))
            .collect();
        let expected: Vec<(u64, Kind)> = (0..BUFFERS)
            .flat_map(|stamp| [(stamp, Kind::Key), (stamp, Kind::Sync)])
            .collect();
        assert_eq!(delivered, expected, "the dropped delivery never arrives");

        // The receiver posted its buffers again: the next delivery starts with
        // `Dropped`, and the client resyncs from there.
        assert!(send(&mut outbox, &key(101, KEY_UP), 101));
        let kinds: Vec<Kind> = core::iter::from_fn(|| receiver.next_event())
            .map(|event| event.kind)
            .collect();
        assert_eq!(kinds, [Kind::Dropped, Kind::Key, Kind::Sync]);
        assert_eq!(receiver.rejected(), 0);
        assert!(BUFFER_BYTES >= 3 * EVENT_SIZE as u64);
    }

    #[test]
    fn waiting_returns_what_arrived_and_sleeps_only_on_nothing() {
        let pages = Box::new(Pages([0; 8192]));
        let control = (&raw const pages.0).expose_provenance() as u64;
        // SAFETY: the pages are zeroed, aligned and live until the end of the test.
        let channel = unsafe { EventChannel::at(control) };
        let data = data_area(control);
        // SAFETY: the data page is readable for the receiver's life.
        let mut receiver = unsafe { Receiver::new(channel, data, NoEvent) };
        let mut outbox = Outbox::new();
        let focus = [Event::new(1, 1, Kind::Focus, 0, 0), Event::sync(1, 1)];
        // SAFETY: the data page is mapped read/write.
        assert!(unsafe { deliver(channel, data, NoEvent, &mut outbox, focus.into_iter(), 1) });
        let first = receiver.wait_event().expect("a delivery is there");
        assert_eq!((first.kind, first.value), (Kind::Focus, 0));
        assert_eq!(
            receiver.wait_event().map(|event| event.kind),
            Ok(Kind::Sync)
        );
        // With nothing delivered it sleeps on the EventCount, which `NoEvent`
        // refuses.
        assert_eq!(
            receiver.wait_event().map(|event| event.kind),
            Err(WaitError::Event(Unwaitable))
        );
    }
}

/// Host tests of the outputs' arrangement: the default row, damage clipped to
/// each viewport, the pointer on the union, where new windows go, windows
/// leaving a removed output, and moving the origin.
#[cfg(test)]
mod layout {
    use {
        compositor_core::{
            layout::{Layout, MAX_OUTPUTS},
            router::{Output, Router},
            windows::Rect,
        },
        vesper_input_event::{
            record::{Event, Kind},
            usage::{code, generic_desktop, page},
        },
    };

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    /// The board's pair: HDMI at 1024x600 and the panel at 240x320 to its
    /// right, tops aligned, an L.
    fn hdmi_and_panel() -> Layout {
        Layout::row(&[Some((1024, 600)), Some((240, 320))])
    }

    #[test]
    fn outputs_start_in_a_row_in_index_order() {
        let layout = hdmi_and_panel();
        assert_eq!(layout.viewport(0), Some(rect(0, 0, 1024, 600)));
        assert_eq!(layout.viewport(1), Some(rect(1024, 0, 240, 320)));
        // A missing output leaves no gap: the next starts where the last ended.
        let missing = Layout::row(&[None, Some((240, 320))]);
        assert_eq!(missing.viewport(0), None);
        assert_eq!(missing.viewport(1), Some(rect(0, 0, 240, 320)));
        let too_many = Layout::row(&[Some((10, 10)); MAX_OUTPUTS + 1]);
        assert_eq!(too_many.viewports().count(), MAX_OUTPUTS);
        assert!(Layout::new().is_empty());
    }

    #[test]
    fn damage_is_clipped_to_each_viewport_in_its_own_coordinates() {
        let layout = hdmi_and_panel();
        // A window spanning the seam.
        let damage = rect(1000, 100, 100, 50);
        assert_eq!(layout.local(0, &damage), Some(rect(1000, 100, 24, 50)));
        assert_eq!(layout.local(1, &damage), Some(rect(0, 100, 76, 50)));
        // Below the panel only the HDMI output shows it.
        assert_eq!(layout.local(1, &rect(1100, 400, 10, 10)), None);
        assert_eq!(layout.local(0, &rect(1100, 400, 10, 10)), None);
        assert_eq!(
            layout.to_local(1, rect(1000, 100, 100, 50)),
            Some(rect(-24, 100, 100, 50)),
            "a window keeps its size, its origin moves"
        );
    }

    #[test]
    fn the_pointer_stays_on_the_union() {
        let layout = hdmi_and_panel();
        assert_eq!(layout.clamp(500, 300), (500, 300), "inside");
        assert_eq!(layout.clamp(2000, 100), (1263, 100), "right of the panel");
        assert_eq!(layout.clamp(1100, 340), (1100, 319), "just below the panel");
        assert_eq!(
            layout.clamp(1100, 500),
            (1023, 500),
            "far below the panel the HDMI edge is nearer"
        );
        assert_eq!(layout.clamp(-5, -5), (0, 0));
        // Crossing the seam where the outputs touch.
        assert_eq!(layout.step((1020, 100), 10, 0), (1030, 100));
        // Moving right below the panel stops at the HDMI edge.
        assert_eq!(layout.step((1020, 500), 10, 0), (1023, 500));
        // A diagonal step slides along the edge.
        assert_eq!(layout.step((1100, 310), 5, 20), (1105, 319));
        // Gapped outputs: the pointer does not cross the gap.
        let mut gapped = Layout::new();
        gapped.set(0, Some(rect(0, 0, 100, 100)));
        gapped.set(1, Some(rect(200, 0, 100, 100)));
        assert_eq!(gapped.step((95, 50), 30, 0), (99, 50));
        // Without outputs nothing is clamped.
        assert_eq!(Layout::new().clamp(7, 8), (7, 8));
    }

    #[test]
    fn the_router_moves_the_pointer_across_outputs() {
        let mut router = Router::with_layout(hdmi_and_panel());
        assert_eq!(
            router.pointer(),
            (512, 300),
            "the middle of the first output"
        );
        let mut out = Output::new();
        let dx = Event::new(
            5,
            1,
            Kind::Rel,
            code(page::GENERIC_DESKTOP, generic_desktop::X),
            600,
        );
        router.feed(&dx, &mut out);
        router.feed(&Event::sync(5, 1), &mut out);
        assert_eq!(router.pointer(), (1112, 300), "on the panel");
        router.feed(&dx, &mut out);
        router.feed(&Event::sync(5, 1), &mut out);
        assert_eq!(router.pointer(), (1263, 300), "at the panel's right edge");
        assert_eq!(router.layout().output_at(1263, 300), Some(1));
    }

    #[test]
    fn a_new_window_opens_on_the_output_under_the_pointer() {
        let layout = hdmi_and_panel();
        assert_eq!(layout.place((500, 300), 200, 100, 24), (24, 24));
        // On the panel, moved left to fit its 240 pixels.
        assert_eq!(layout.place((1100, 100), 200, 100, 60), (1064, 60));
        // Wider than the panel: at its left edge, hanging off the right.
        assert_eq!(layout.place((1100, 100), 400, 100, 60), (1024, 60));
        // A pointer off every output: the first output.
        assert_eq!(layout.place((1100, 500), 200, 100, 24), (24, 24));
    }

    #[test]
    fn windows_wholly_on_a_removed_output_move_and_keep_their_size() {
        let full = hdmi_and_panel();
        let panel = full.viewport(1).expect("the panel");
        let mut remaining = full;
        remaining.set(1, None);
        // Wholly on the panel: onto the HDMI output, at the same offset.
        assert_eq!(
            remaining.rehome(rect(1034, 20, 100, 50), panel, (500, 300)),
            Some(rect(10, 20, 100, 50))
        );
        // Partly on the HDMI output: it stays.
        assert_eq!(
            remaining.rehome(rect(1000, 20, 100, 50), panel, (500, 300)),
            None
        );
        // Nothing left: nowhere to go.
        let mut none = remaining;
        none.set(0, None);
        assert_eq!(none.rehome(rect(1034, 20, 100, 50), panel, (0, 0)), None);
    }

    #[test]
    fn renormalizing_moves_the_lowest_x_output_to_the_origin() {
        let mut layout = Layout::new();
        layout.set(0, Some(rect(240, 50, 1024, 600)));
        layout.set(1, Some(rect(0, 100, 240, 320)));
        assert_eq!(layout.renormalize(), (0, -100));
        assert_eq!(layout.viewport(1), Some(rect(0, 0, 240, 320)));
        assert_eq!(layout.viewport(0), Some(rect(240, -50, 1024, 600)));
        assert_eq!(layout.renormalize(), (0, 0), "already normal");
    }
}

/// Host tests of moving a window by dragging it with Alt held.
#[cfg(test)]
mod drag {
    use {
        compositor_core::drag::{Fed, Mover},
        vesper_input_event::{
            record::{Event, KEY_DOWN, KEY_UP, Kind},
            usage::{code, generic_desktop, page},
        },
    };

    const LEFT: u32 = 0x0009_0001;
    const LEFT_ALT: u32 = 0x0007_00e2;
    const RIGHT_ALT: u32 = 0x0007_00e6;

    fn key(code: u32, value: i32) -> Event {
        Event::new(5, 1, Kind::Key, code, value)
    }

    fn sync() -> Event {
        Event::sync(5, 1)
    }

    /// The pointer at (`x`, `y`) in the window, as the router sends it.
    fn at(x: i32, y: i32) -> [Event; 2] {
        [
            Event::new(
                5,
                1,
                Kind::Abs,
                code(page::GENERIC_DESKTOP, generic_desktop::X),
                x,
            ),
            Event::new(
                5,
                1,
                Kind::Abs,
                code(page::GENERIC_DESKTOP, generic_desktop::Y),
                y,
            ),
        ]
    }

    /// Feed a frame: `events` and its `Sync`; what each meant.
    fn frame(mover: &mut Mover, events: &[Event]) -> Vec<Fed> {
        events
            .iter()
            .chain(core::iter::once(&sync()))
            .map(|event| mover.feed(event))
            .collect()
    }

    #[test]
    fn a_plain_drag_is_the_clients() {
        let mut mover = Mover::new((100, 50));
        assert!(
            frame(&mut mover, &at(10, 10))
                .iter()
                .all(|&fed| fed == Fed::Pass)
        );
        assert_eq!(frame(&mut mover, &[key(LEFT, KEY_DOWN)])[0], Fed::Pass);
        assert!(
            frame(&mut mover, &at(40, 30))
                .iter()
                .all(|&fed| fed == Fed::Pass)
        );
        assert!(!mover.is_moving());
        assert_eq!(mover.place(), (100, 50));
    }

    #[test]
    fn alt_and_a_left_drag_move_the_window_with_the_pointer() {
        let mut mover = Mover::new((100, 50));
        frame(&mut mover, &at(10, 10));
        assert_eq!(frame(&mut mover, &[key(LEFT_ALT, KEY_DOWN)])[0], Fed::Pass);
        assert_eq!(
            frame(&mut mover, &[key(LEFT, KEY_DOWN)]),
            [Fed::Moving, Fed::Moving],
            "the press starts a move, and nothing moved yet"
        );
        assert!(mover.is_moving());
        assert_eq!(
            mover.take_move(),
            None,
            "the pointer is on the grabbed point"
        );
        // The pointer 30 right and 20 down of the grabbed point.
        assert_eq!(
            frame(&mut mover, &at(40, 30)),
            [Fed::Moving, Fed::Moving, Fed::Moving]
        );
        assert_eq!(mover.take_move(), Some((130, 70)));
        assert_eq!(mover.take_move(), None, "once per batch");
        // After the move the router measures from the new place: the
        // pointer 5 left of the grabbed point.
        frame(&mut mover, &at(5, 10));
        assert_eq!(mover.take_move(), Some((125, 70)));
        // Releasing Alt does not end the move; releasing the button does.
        assert_eq!(frame(&mut mover, &[key(LEFT_ALT, KEY_UP)])[1], Fed::Moving);
        assert_eq!(frame(&mut mover, &[key(LEFT, KEY_UP)])[0], Fed::Moving);
        assert!(!mover.is_moving());
        assert_eq!(frame(&mut mover, &at(50, 50))[2], Fed::Pass);
        assert_eq!(mover.take_move(), None);
        assert_eq!(mover.place(), (125, 70));
    }

    /// The board's Wood read three frames per game tic, all routed before
    /// its last move; the window must follow the pointer, not swing away.
    #[test]
    fn a_batch_of_frames_measured_from_one_place_moves_once() {
        // The window at 370 as the compositor routes; the pointer grabbed it
        // 91 in, and moves 3 right per frame, three frames per batch.
        let mut compositor_place = 370;
        let mut mover = Mover::new((compositor_place, 0));
        let mut pointer = 461;
        frame(&mut mover, &at(pointer - compositor_place, 5));
        frame(&mut mover, &[key(LEFT_ALT, KEY_DOWN), key(LEFT, KEY_DOWN)]);
        for _batch in 0..40 {
            for _frame in 0..3 {
                pointer += 3;
                frame(&mut mover, &at(pointer - compositor_place, 5));
            }
            if let Some((x, _y)) = mover.take_move() {
                compositor_place = x;
            }
            assert_eq!(
                compositor_place,
                pointer - 91,
                "the grabbed point under the pointer"
            );
        }
    }

    #[test]
    fn either_alt_starts_a_move_and_losing_the_focus_forgets_them() {
        let mut mover = Mover::new((0, 0));
        frame(&mut mover, &[key(RIGHT_ALT, KEY_DOWN)]);
        assert_eq!(frame(&mut mover, &[key(LEFT, KEY_DOWN)])[0], Fed::Moving);
        frame(&mut mover, &[key(LEFT, KEY_UP)]);
        // Alt is released while another window has the focus: this window
        // never hears it, so losing the focus forgets it.
        frame(&mut mover, &[Event::new(5, 1, Kind::Focus, 0, 0)]);
        assert_eq!(frame(&mut mover, &[key(LEFT, KEY_DOWN)])[0], Fed::Pass);
        assert!(!mover.is_moving());
    }

    #[test]
    fn a_window_the_client_moved_moves_from_there() {
        let mut mover = Mover::new((0, 0));
        mover.moved_to((300, 200));
        frame(&mut mover, &at(10, 10));
        frame(&mut mover, &[key(LEFT_ALT, KEY_DOWN), key(LEFT, KEY_DOWN)]);
        frame(&mut mover, &at(11, 12));
        assert_eq!(mover.take_move(), Some((301, 202)));
    }
}

/// Host tests of turning outputs and rearranging them: the turned size, where
/// a viewport's pixels and rectangles land in an unturned output's memory,
/// drawing a turned output, overlaps, the output a window is mostly on, and
/// the windows and pointer following a moved origin.
#[cfg(test)]
mod turning {
    use compositor_core::{
        blit::{Canvas, Format, present_turned},
        layout::{Layout, native_point, native_rect, turned_size},
        router::Router,
        windows::{Rect, Window},
    };

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_quarter_turn_swaps_width_and_height() {
        assert_eq!(turned_size((240, 320), 0), (240, 320));
        assert_eq!(turned_size((240, 320), 1), (320, 240));
        assert_eq!(turned_size((240, 320), 2), (240, 320));
        assert_eq!(turned_size((240, 320), 3), (320, 240));
    }

    #[test]
    fn a_clockwise_turn_puts_the_top_left_pixel_where_expected() {
        // An output 4 wide and 3 high; turned a quarter, its viewport is 3 by 4.
        let native = (4, 3);
        assert_eq!(native_point((0, 0), 0, native), (0, 0));
        assert_eq!(native_point((0, 0), 1, native), (3, 0), "top right");
        assert_eq!(native_point((0, 0), 2, native), (3, 2), "bottom right");
        assert_eq!(native_point((0, 0), 3, native), (0, 2), "bottom left");
        // Along the viewport's top edge: down the output's right edge.
        assert_eq!(native_point((2, 0), 1, native), (3, 2));
        // The viewport's bottom right corner is the native top left for r90's
        // opposite, r270.
        assert_eq!(native_point((2, 3), 3, native), (3, 0));
    }

    #[test]
    fn a_turned_rectangle_covers_the_native_points_of_its_corners() {
        let native = (40, 30);
        for turns in 0..4 {
            let (width, height) = turned_size(native, turns);
            let inside = rect(3, 5, 7, 4);
            assert!(inside.right() <= i64::from(width) && inside.bottom() <= i64::from(height));
            let turned = native_rect(inside, turns, native);
            for (x, y) in [(3, 5), (9, 5), (3, 8), (9, 8)] {
                let (native_x, native_y) = native_point((x, y), turns, native);
                assert!(
                    turned.contains(
                        i32::try_from(native_x).expect("small"),
                        i32::try_from(native_y).expect("small")
                    ),
                    "turn {turns}: corner {x},{y} at {native_x},{native_y} outside {turned:?}"
                );
            }
            assert_eq!(
                u64::from(turned.width) * u64::from(turned.height),
                28,
                "turn {turns}: the same pixels"
            );
        }
    }

    #[test]
    fn a_turned_output_receives_each_pixel_where_the_turn_puts_it() {
        // A 3 by 2 viewport of an output 2 wide and 3 high, turned a quarter.
        let mut pixels = [1_u32, 2, 3, 4, 5, 6];
        let canvas = Canvas {
            pixels: &mut pixels,
            pitch: 3,
            width: 3,
            height: 2,
        };
        let mut output = [0_u8; 2 * 3 * 4];
        present_turned(
            &canvas,
            Format::Xrgb8888,
            &mut output,
            8,
            Format::Xrgb8888,
            &canvas.bounds(),
            1,
            (2, 3),
        );
        let words: Vec<u32> = output
            .as_chunks::<4>()
            .0
            .iter()
            .map(|word| u32::from_le_bytes(*word))
            .collect();
        // The viewport's top row (1 2 3) runs down the output's right column,
        // its bottom row (4 5 6) down the left one.
        assert_eq!(words, [4, 1, 5, 2, 6, 3]);
        // A canvas of the wrong size for the turn is left alone.
        let mut untouched = [0_u8; 2 * 3 * 4];
        present_turned(
            &canvas,
            Format::Xrgb8888,
            &mut untouched,
            8,
            Format::Xrgb8888,
            &canvas.bounds(),
            1,
            (3, 2),
        );
        assert!(untouched.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn viewports_may_touch_or_gap_but_not_overlap() {
        let layout = Layout::row(&[Some((1024, 600)), Some((240, 320))]);
        assert!(!layout.overlaps(1, &rect(1024, 0, 240, 320)), "where it is");
        assert!(!layout.overlaps(1, &rect(1100, 400, 320, 240)), "a gap");
        assert!(
            layout.overlaps(1, &rect(1000, 0, 240, 320)),
            "over the HDMI"
        );
        assert!(!layout.overlaps(0, &rect(0, 0, 1024, 600)), "itself only");
    }

    #[test]
    fn a_window_is_on_the_output_that_shows_most_of_it() {
        let layout = Layout::row(&[Some((1024, 600)), Some((240, 320))]);
        assert_eq!(layout.output_of(&rect(10, 10, 100, 100)), Some(0));
        assert_eq!(
            layout.output_of(&rect(1000, 10, 100, 100)),
            Some(1),
            "76 of 100 columns"
        );
        assert_eq!(layout.output_of(&rect(2000, 2000, 10, 10)), None);
    }

    #[test]
    fn windows_and_the_pointer_follow_a_moved_origin() {
        let mut router = Router::with_layout(Layout::row(&[Some((1024, 600)), Some((240, 320))]));
        assert!(router.windows_mut().add(Window {
            id: 1,
            client: 1,
            rect: rect(100, 50, 200, 100),
        }));
        // The panel moves to the left of the HDMI output: the origin moves
        // 240 to the right.
        let mut layout = *router.layout();
        layout.set(1, Some(rect(-240, 0, 240, 320)));
        let shift = layout.renormalize();
        assert_eq!(shift, (240, 0));
        router.set_layout(layout, shift);
        assert_eq!(router.layout().viewport(0), Some(rect(240, 0, 1024, 600)));
        assert_eq!(
            router.windows().get(1).map(|window| window.rect),
            Some(rect(340, 50, 200, 100))
        );
        assert_eq!(
            router.pointer(),
            (752, 300),
            "still in the HDMI output's middle"
        );
    }
}
