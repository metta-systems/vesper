//! `window_activation_v1` and `window_placement_v1`: what an image's
//! components call to raise, focus and place any window, not only their own
//! (UI-COMPOSITOR-13, UI-COMPOSITOR-14).

use {
    crate::shared::{self, MAX_TITLE},
    compositor_server::{
        window_activation_v1::{Exception as ActivationException, WindowActivationV1},
        window_placement_v1::{Exception as PlacementException, WindowPlacementV1},
    },
    libcompositor_core::router::Output,
    libmeddle_runtime::{DataArea, IoRec as StageRec},
    libobject::{RawKey, export::init_return_key, thread::ThreadReturnKey},
};

/// The compositor, as the components that arrange windows see it.
pub struct Windows;

/// Record the `Thread.Return` key the exports answer with.
fn enter() {
    init_return_key(&ThreadReturnKey::from_key(RawKey::from_wire(
        shared::init().return_key,
    )));
}

/// Put `window` on top; whether it exists.
fn raise(window: u32) -> bool {
    let mut turn = shared::enter();
    let state = shared::state(&mut turn);
    if !state.router.windows_mut().raise(window) {
        return false;
    }
    state.damage_window(window);
    shared::wake();
    true
}

/// Give `window` the keyboard focus; whether it exists.
fn focus(window: u32) -> bool {
    let mut turn = shared::enter();
    let state = shared::state(&mut turn);
    if state.rect_of(window).is_none() {
        return false;
    }
    let stamp = libuser::clock::now_ns();
    let mut out = Output::new();
    state.router.focus_window(window, stamp, &mut out);
    state.deliver(&out, stamp);
    true
}

impl WindowActivationV1 for Windows {
    fn enter(_badge: u64) {
        enter();
    }

    fn window_by_title(badge: u64, title: StageRec) -> Result<u32, ActivationException> {
        let (_, exported) = shared::init()
            .area_for_badge(badge)
            .ok_or(ActivationException::NotPermitted)?;
        let area = DataArea {
            base: exported.base,
            len: exported.len,
        };
        let length = usize::try_from(title.len).unwrap_or(usize::MAX);
        if !area.contains(&title) || length > MAX_TITLE {
            return Err(ActivationException::NotPermitted);
        }
        let mut bytes = [0; MAX_TITLE];
        if !area.read_bytes(title.base - area.base, &mut bytes[..length]) {
            return Err(ActivationException::NotPermitted);
        }
        let mut turn = shared::enter();
        let state = shared::state(&mut turn);
        // Window `n` is surface slot `n - 1`, and slots are never reused, so
        // the last match is the newest window.
        let found = state
            .surfaces
            .iter()
            .enumerate()
            .rev()
            .find_map(|(slot, surface)| {
                let surface = surface.as_ref()?;
                let id = u32::try_from(slot + 1).ok()?;
                (surface.title[..surface.title_len] == bytes[..length]
                    && state.rect_of(id).is_some())
                .then_some(id)
            });
        found.ok_or(ActivationException::NoWindow)
    }

    fn raise(_badge: u64, window: u32) -> Result<(), ActivationException> {
        raise(window)
            .then_some(())
            .ok_or(ActivationException::NoWindow)
    }

    fn focus(_badge: u64, window: u32) -> Result<(), ActivationException> {
        focus(window)
            .then_some(())
            .ok_or(ActivationException::NoWindow)
    }

    fn activate(_badge: u64, window: u32) -> Result<(), ActivationException> {
        (raise(window) && focus(window))
            .then_some(())
            .ok_or(ActivationException::NoWindow)
    }
}

compositor_server::window_activation_v1_export!(Windows);

impl WindowPlacementV1 for Windows {
    fn enter(_badge: u64) {
        enter();
    }

    fn move_window(window: u32, x: i32, y: i32) -> Result<(), PlacementException> {
        let mut turn = shared::enter();
        let state = shared::state(&mut turn);
        if state.rect_of(window).is_none() {
            return Err(PlacementException::NoWindow);
        }
        state.damage_window(window);
        state.router.windows_mut().move_to(window, x, y);
        state.damage_window(window);
        shared::wake();
        Ok(())
    }

    fn position(window: u32) -> Result<(i32, i32), PlacementException> {
        let mut turn = shared::enter();
        let rect = shared::state(&mut turn)
            .rect_of(window)
            .ok_or(PlacementException::NoWindow)?;
        Ok((rect.x, rect.y))
    }

    fn set_size(window: u32, _width: u32, _height: u32) -> Result<(), PlacementException> {
        exists(window)?;
        Err(PlacementException::NotImplemented)
    }

    fn set_fullscreen(window: u32, _fullscreen: bool) -> Result<(), PlacementException> {
        exists(window)?;
        Err(PlacementException::NotImplemented)
    }
}

/// `no_window` unless `window` exists.
fn exists(window: u32) -> Result<(), PlacementException> {
    let mut turn = shared::enter();
    shared::state(&mut turn)
        .rect_of(window)
        .map(|_| ())
        .ok_or(PlacementException::NoWindow)
}

compositor_server::window_placement_v1_export!(Windows);
