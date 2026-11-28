mod sdl2;

use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use sdl3_sys::error::SDL_GetError;
use sdl3_sys::events::{SDL_Event, SDL_EventType, SDL_PollEvent};
use sdl3_sys::gamepad::*;
use sdl3_sys::hints::{
    SDL_SetHint, SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, SDL_HINT_WINDOWS_ENABLE_MESSAGELOOP,
};
use sdl3_sys::init::{SDL_InitSubSystem, SDL_QuitSubSystem, SDL_INIT_GAMEPAD};
use sdl3_sys::joystick::SDL_JoystickID;
use sdl3_sys::main::SDL_SetMainReady;
use slint::platform::{Key, WindowEvent};
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, Timer, TimerMode, Window};

use super::{ctx, reader_ui, Ctx};
use crate::{
    AppApi, ChangelogApi, DialogApi, DownloadApi, GameSettingsApi, GamesApi, SettingsApi,
    UpdateApi, WindowInfo,
};

const IDLE_POLL: Duration = Duration::from_millis(180);
const ACTIVE_POLL: Duration = Duration::from_millis(16);
const FIRST_REPEAT: Duration = Duration::from_millis(325);
const REPEAT: Duration = Duration::from_millis(105);
const STICK_ENTER: i32 = 16_000;
const STICK_RELEASE: i32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Back,
    GameSettings,
    Accept,
    PreviousTab,
    NextTab,
    AppSettings,
    Favorite,
    Move(Direction),
}

const BUTTON_ACTIONS: [Action; 7] = [
    Action::Back,
    Action::GameSettings,
    Action::Accept,
    Action::PreviousTab,
    Action::NextTab,
    Action::AppSettings,
    Action::Favorite,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn delta(self) -> (i32, i32) {
        match self {
            Self::Left => (-1, 0),
            Self::Right => (1, 0),
            Self::Up => (0, -1),
            Self::Down => (0, 1),
        }
    }
}

#[derive(Default)]
struct Sample {
    buttons: [bool; BUTTON_ACTIONS.len()],
    dpad: (i32, i32),
    sticks: [(i32, i32); 2],
}

impl Sample {
    fn direction(&self, previous: Option<Direction>) -> Option<Direction> {
        let (dx, dy) = self.dpad;
        if let Some(direction) = direction(dx, dy, 1) {
            return Some(direction);
        }
        let strongest = self
            .sticks
            .iter()
            .copied()
            .max_by_key(|(x, y)| x.abs().max(y.abs()))?;
        if let Some(held) = previous {
            let (hx, hy) = held.delta();
            let strength = self
                .sticks
                .iter()
                .map(|(x, y)| x * hx + y * hy)
                .max()
                .unwrap_or(0);
            if strength >= STICK_RELEASE
                && strength + 6_000 > strongest.0.abs().max(strongest.1.abs())
            {
                return Some(held);
            }
        }
        direction(strongest.0, strongest.1, STICK_ENTER)
    }
}

fn direction(x: i32, y: i32, threshold: i32) -> Option<Direction> {
    if x.abs().max(y.abs()) < threshold {
        return None;
    }
    Some(if x.abs() >= y.abs() {
        if x < 0 {
            Direction::Left
        } else {
            Direction::Right
        }
    } else if y < 0 {
        Direction::Up
    } else {
        Direction::Down
    })
}

#[derive(Default)]
struct Navigation {
    buttons: [bool; BUTTON_ACTIONS.len()],
    direction: Option<Direction>,
    repeat_at: Option<Instant>,
    armed: bool,
}

impl Navigation {
    fn update(&mut self, sample: Sample, focused: bool, now: Instant) -> Option<Action> {
        let new_direction = sample.direction(self.direction);
        let pressed = sample
            .buttons
            .iter()
            .zip(self.buttons)
            .position(|(down, old)| *down && !old);
        self.buttons = sample.buttons;
        if !focused || !self.armed {
            self.armed = focused && new_direction.is_none() && !self.buttons.contains(&true);
            self.direction = None;
            self.repeat_at = None;
            return None;
        }

        let moved = new_direction != self.direction;
        self.direction = new_direction;
        let navigation = if moved {
            self.repeat_at = new_direction.map(|_| now + FIRST_REPEAT);
            new_direction.map(Action::Move)
        } else if self.repeat_at.is_some_and(|deadline| now >= deadline) {
            self.repeat_at = Some(now + REPEAT);
            new_direction.map(Action::Move)
        } else {
            None
        };
        pressed.map(|index| BUTTON_ACTIONS[index]).or(navigation)
    }
}

struct Pad {
    id: SDL_JoystickID,
    handle: NonNull<SDL_Gamepad>,
    navigation: Navigation,
}

impl Pad {
    fn read(&self) -> Sample {
        let button = |button| unsafe { SDL_GetGamepadButton(self.handle.as_ptr(), button) };
        let axis = |axis| unsafe { i32::from(SDL_GetGamepadAxis(self.handle.as_ptr(), axis)) };
        Sample {
            buttons: [
                button(SDL_GAMEPAD_BUTTON_EAST),
                button(SDL_GAMEPAD_BUTTON_NORTH),
                button(SDL_GAMEPAD_BUTTON_SOUTH),
                button(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER),
                button(SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER),
                button(SDL_GAMEPAD_BUTTON_START),
                button(SDL_GAMEPAD_BUTTON_WEST),
            ],
            dpad: (
                i32::from(button(SDL_GAMEPAD_BUTTON_DPAD_RIGHT))
                    - i32::from(button(SDL_GAMEPAD_BUTTON_DPAD_LEFT)),
                i32::from(button(SDL_GAMEPAD_BUTTON_DPAD_DOWN))
                    - i32::from(button(SDL_GAMEPAD_BUTTON_DPAD_UP)),
            ),
            sticks: [
                (axis(SDL_GAMEPAD_AXIS_LEFTX), axis(SDL_GAMEPAD_AXIS_LEFTY)),
                (axis(SDL_GAMEPAD_AXIS_RIGHTX), axis(SDL_GAMEPAD_AXIS_RIGHTY)),
            ],
        }
    }
}

impl Drop for Pad {
    fn drop(&mut self) {
        unsafe { SDL_CloseGamepad(self.handle.as_ptr()) };
    }
}

struct Gamepads {
    pads: Vec<Pad>,
}

impl Gamepads {
    fn new() -> Result<Self, String> {
        unsafe {
            SDL_SetMainReady();
            SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1".as_ptr());
            SDL_SetHint(SDL_HINT_WINDOWS_ENABLE_MESSAGELOOP, c"0".as_ptr());
            if !SDL_InitSubSystem(SDL_INIT_GAMEPAD) {
                return Err(std::ffi::CStr::from_ptr(SDL_GetError())
                    .to_string_lossy()
                    .into_owned());
            }
        }
        Ok(Self { pads: Vec::new() })
    }

    fn poll(&mut self, focused: bool) -> Option<Action> {
        let mut event = std::mem::MaybeUninit::<SDL_Event>::uninit();
        while unsafe { SDL_PollEvent(event.as_mut_ptr()) } {
            let event = unsafe { event.assume_init() };
            match SDL_EventType(unsafe { event.r#type }) {
                SDL_EventType::GAMEPAD_ADDED => {
                    let id = unsafe { event.gdevice.which };
                    if !self.pads.iter().any(|pad| pad.id == id) {
                        if let Some(handle) = NonNull::new(unsafe { SDL_OpenGamepad(id) }) {
                            self.pads.push(Pad {
                                id,
                                handle,
                                navigation: Navigation::default(),
                            });
                        }
                    }
                }
                SDL_EventType::GAMEPAD_REMOVED => {
                    let id = unsafe { event.gdevice.which };
                    self.pads.retain(|pad| pad.id != id);
                }
                _ => {}
            }
        }

        let now = Instant::now();
        let mut action = None;
        for pad in &mut self.pads {
            let next = pad.navigation.update(pad.read(), focused, now);
            action = action.or(next);
        }
        action
    }
}

impl Drop for Gamepads {
    fn drop(&mut self) {
        self.pads.clear();
        unsafe { SDL_QuitSubSystem(SDL_INIT_GAMEPAD) };
    }
}

enum ControllerInput {
    Sdl3(Gamepads),
    Sdl2(sdl2::Gamepads),
}

impl ControllerInput {
    fn new() -> Option<Self> {
        let prefer_sdl2 =
            std::env::var("MUKYU_CONTROLLER_BACKEND").is_ok_and(|value| value == "sdl2");
        let backends = if prefer_sdl2 {
            [Self::sdl2, Self::sdl3]
        } else {
            [Self::sdl3, Self::sdl2]
        };
        backends.into_iter().find_map(|open| open())
    }

    fn sdl3() -> Option<Self> {
        match Gamepads::new() {
            Ok(gamepads) => Some(Self::Sdl3(gamepads)),
            Err(error) => {
                eprintln!("SDL3 controller backend unavailable: {error}");
                None
            }
        }
    }

    fn sdl2() -> Option<Self> {
        match sdl2::Gamepads::new() {
            Ok(gamepads) => Some(Self::Sdl2(gamepads)),
            Err(error) => {
                eprintln!("SDL2 controller backend unavailable: {error}");
                None
            }
        }
    }

    fn poll(&mut self, focused: bool) -> Option<Action> {
        match self {
            Self::Sdl3(gamepads) => gamepads.poll(focused),
            Self::Sdl2(gamepads) => gamepads.poll(focused),
        }
    }

    fn has_pads(&self) -> bool {
        match self {
            Self::Sdl3(gamepads) => !gamepads.pads.is_empty(),
            Self::Sdl2(gamepads) => gamepads.has_pads(),
        }
    }
}

pub(super) fn focused(window: &Window) -> bool {
    window
        .with_winit_window(|native| native.has_focus())
        .unwrap_or(false)
}

pub(super) fn start() -> Option<Rc<Timer>> {
    let gamepads = std::cell::RefCell::new(ControllerInput::new()?);
    let timer = Rc::new(Timer::default());
    let weak_timer = Rc::downgrade(&timer);
    let interval = std::cell::Cell::new(IDLE_POLL);
    timer.start(TimerMode::Repeated, IDLE_POLL, move || {
        let c = ctx();
        let reader = reader_ui::focused_reader(&c);
        let active = (reader.is_some() || focused(c.app.window()))
            && !c.app.global::<GameSettingsApi>().get_picker_open();
        let mut gamepads = gamepads.borrow_mut();
        let action = gamepads.poll(active);
        let next_interval = if !gamepads.has_pads() || !active {
            IDLE_POLL
        } else {
            ACTIVE_POLL
        };
        if interval.replace(next_interval) != next_interval {
            if let Some(timer) = weak_timer.upgrade() {
                timer.set_interval(next_interval);
            }
        }
        if let Some(action) = action {
            dispatch(&c, reader.as_ref(), action);
        }
    });
    Some(timer)
}

fn key(window: &Window, key: Key) {
    window.dispatch_event(WindowEvent::KeyPressed { text: key.into() });
    window.dispatch_event(WindowEvent::KeyReleased { text: key.into() });
}

fn popup_action(window: &Window, action: Action) {
    match action {
        Action::Back => key(window, Key::Escape),
        Action::Accept => key(window, Key::Return),
        Action::Move(Direction::Up) => key(window, Key::UpArrow),
        Action::Move(Direction::Down) => key(window, Key::DownArrow),
        _ => {}
    }
}

fn dispatch(c: &Rc<Ctx>, reader: Option<&crate::ReaderWindow>, action: Action) {
    if let Some(reader) = reader {
        match action {
            Action::Back => reader.invoke_close_reader(),
            Action::Accept | Action::Move(Direction::Right) => reader.invoke_next(),
            Action::Move(Direction::Left) => reader.invoke_prev(),
            _ => {}
        }
        return;
    }

    if action == Action::Back {
        c.app.invoke_controller_cancel_press();
    }

    let settings = c.app.global::<SettingsApi>();
    let popup = c.app.global::<WindowInfo>().get_menu_open();
    let update_overlay =
        c.app.global::<UpdateApi>().get_open() || c.app.global::<ChangelogApi>().get_open();
    let action_dialog =
        c.app.global::<DialogApi>().get_open() || c.app.global::<DownloadApi>().get_open();
    let overlay =
        settings.get_open() || update_overlay || action_dialog || c.app.get_game_settings_active();
    let api = c.app.global::<AppApi>();
    if popup {
        c.app.set_controller_active(true);
        popup_action(c.app.window(), action);
        return;
    }
    if overlay {
        c.app.set_controller_active(true);
        match action {
            Action::Back => api.invoke_escape(),
            Action::Accept => c.app.invoke_controller_dialog_accept(),
            Action::Move(direction) => {
                let (x, y) = direction.delta();
                c.app.invoke_controller_dialog_move(x, y);
            }
            _ => {}
        }
        return;
    }
    if action == Action::Favorite {
        c.app.invoke_controller_favorite();
        return;
    }

    c.app.set_controller_active(true);
    c.app.global::<GamesApi>().set_controller_active(true);
    match action {
        Action::Move(direction) => {
            let (x, y) = direction.delta();
            c.app.invoke_controller_move(x, y);
        }
        Action::Accept => c.app.invoke_controller_accept(),
        Action::GameSettings => c.app.invoke_controller_settings(),
        Action::AppSettings => c.app.invoke_controller_app_settings(),
        Action::PreviousTab | Action::NextTab => {
            let step = if action == Action::PreviousTab { -1 } else { 1 };
            let current = api.get_tab();
            let tab = adjacent_tab(current, step);
            if tab != current {
                api.set_tab(tab);
                api.invoke_tab_changed(tab);
            }
        }
        Action::Back | Action::Favorite => {}
    }
}

fn adjacent_tab(current: i32, step: i32) -> i32 {
    (current + step).clamp(0, 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shoulder_tab_navigation_stops_at_both_ends() {
        assert_eq!([0, 1, 2].map(|tab| adjacent_tab(tab, -1)), [0, 0, 1]);
        assert_eq!([0, 1, 2].map(|tab| adjacent_tab(tab, 1)), [1, 2, 2]);
    }

    #[test]
    fn both_sticks_and_dpad_support_immediate_motion_and_repeats() {
        let now = Instant::now();
        let mut nav = Navigation::default();
        assert_eq!(nav.update(Sample::default(), true, now), None);
        let right_stick = || Sample {
            sticks: [(100, 0), (24_000, 1_000)],
            ..Sample::default()
        };
        assert_eq!(
            nav.update(right_stick(), true, now),
            Some(Action::Move(Direction::Right))
        );
        assert_eq!(
            nav.update(right_stick(), true, now + Duration::from_millis(50)),
            None
        );
        assert_eq!(
            nav.update(right_stick(), true, now + FIRST_REPEAT),
            Some(Action::Move(Direction::Right))
        );
        let left_stick = Sample {
            sticks: [(1_000, -23_000), (0, 0)],
            ..Sample::default()
        };
        assert_eq!(
            nav.update(left_stick, true, now + FIRST_REPEAT),
            Some(Action::Move(Direction::Up))
        );
        let dpad = Sample {
            dpad: (-1, 0),
            sticks: [(23_000, 0), (0, 0)],
            ..Sample::default()
        };
        assert_eq!(
            nav.update(dpad, true, now + FIRST_REPEAT),
            Some(Action::Move(Direction::Left))
        );
    }

    #[test]
    fn sdl_gamepad_hotplug_maps_physical_controls() {
        use sdl3_sys::joystick::{
            SDL_AttachVirtualJoystick, SDL_DetachVirtualJoystick, SDL_SetJoystickVirtualAxis,
            SDL_SetJoystickVirtualButton, SDL_VirtualJoystickDesc, SDL_JOYSTICK_TYPE_GAMEPAD,
        };

        let mut gamepads = Gamepads::new().expect("SDL gamepad subsystem");
        let desc = SDL_VirtualJoystickDesc {
            r#type: SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16,
            naxes: SDL_GAMEPAD_AXIS_COUNT.0 as u16,
            nbuttons: SDL_GAMEPAD_BUTTON_COUNT.0 as u16,
            name: c"Mukyu test controller".as_ptr(),
            ..Default::default()
        };
        let id = unsafe { SDL_AttachVirtualJoystick(&desc) };
        assert_ne!(id.0, 0);
        assert_eq!(gamepads.poll(true), None);
        let pad = gamepads.pads.iter().find(|pad| pad.id == id).unwrap();
        let joystick = unsafe { SDL_GetGamepadJoystick(pad.handle.as_ptr()) };
        assert!(unsafe {
            SDL_SetJoystickVirtualButton(joystick, SDL_GAMEPAD_BUTTON_SOUTH.0, true)
        });
        assert_eq!(gamepads.poll(true), Some(Action::Accept));
        assert!(unsafe {
            SDL_SetJoystickVirtualButton(joystick, SDL_GAMEPAD_BUTTON_SOUTH.0, false)
        });
        assert!(unsafe {
            SDL_SetJoystickVirtualButton(joystick, SDL_GAMEPAD_BUTTON_NORTH.0, true)
        });
        assert_eq!(gamepads.poll(true), Some(Action::GameSettings));
        assert!(unsafe {
            SDL_SetJoystickVirtualButton(joystick, SDL_GAMEPAD_BUTTON_NORTH.0, false)
        });
        assert!(unsafe { SDL_SetJoystickVirtualButton(joystick, SDL_GAMEPAD_BUTTON_EAST.0, true) });
        assert_eq!(gamepads.poll(true), Some(Action::Back));
        assert!(unsafe {
            SDL_SetJoystickVirtualButton(joystick, SDL_GAMEPAD_BUTTON_EAST.0, false)
        });
        let set_button = |button: SDL_GamepadButton, pressed| {
            assert!(unsafe { SDL_SetJoystickVirtualButton(joystick, button.0, pressed) });
        };
        set_button(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, true);
        assert_eq!(gamepads.poll(true), Some(Action::PreviousTab));
        set_button(SDL_GAMEPAD_BUTTON_LEFT_SHOULDER, false);
        set_button(SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, true);
        assert_eq!(gamepads.poll(true), Some(Action::NextTab));
        set_button(SDL_GAMEPAD_BUTTON_RIGHT_SHOULDER, false);
        set_button(SDL_GAMEPAD_BUTTON_WEST, true);
        assert_eq!(gamepads.poll(true), Some(Action::Favorite));
        assert!(unsafe {
            SDL_SetJoystickVirtualAxis(joystick, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER.0, i16::MAX)
        });
        assert_eq!(gamepads.poll(true), None);
        assert!(unsafe { SDL_DetachVirtualJoystick(id) });
        assert_eq!(gamepads.poll(true), None);
        assert!(gamepads.pads.iter().all(|pad| pad.id != id));
    }

    #[test]
    fn held_actions_cannot_repeat_or_fire_after_focus_returns() {
        let now = Instant::now();
        let mut nav = Navigation::default();
        let south = || Sample {
            buttons: [false, false, true, false, false, false, false],
            ..Sample::default()
        };
        assert_eq!(nav.update(Sample::default(), true, now), None);
        assert_eq!(nav.update(south(), true, now), Some(Action::Accept));
        assert_eq!(nav.update(south(), true, now + FIRST_REPEAT), None);
        assert_eq!(nav.update(south(), false, now), None);
        assert_eq!(nav.update(south(), true, now), None);
        assert_eq!(nav.update(Sample::default(), true, now), None);
        assert_eq!(nav.update(south(), true, now), Some(Action::Accept));
    }
}
