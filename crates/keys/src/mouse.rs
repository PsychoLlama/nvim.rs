//! The mouse keys: which button a key is about, and what the button did.

#![forbid(unsafe_code)]

use crate::Key;
use crate::extra::*;

/// A mouse button.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MouseButton {
    /// The left button.
    Left,
    /// The middle button.
    Middle,
    /// The right button.
    Right,
    /// The first extra button ("back").
    X1,
    /// The second extra button ("forward").
    X2,
}

/// What a mouse key reports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MouseAction {
    /// A button going down.
    Press,
    /// The mouse moving: with a button held, or with none
    /// ([`SpecialKey::Mousemove`](crate::SpecialKey::Mousemove)).
    Drag,
    /// A button coming up.
    Release,
}

/// What a mouse key means: [`Key::mouse_event`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MouseEvent {
    /// Which button, or `None` for an event with no button in it: a move
    /// with none held, a release with no click before it.
    pub button: Option<MouseButton>,
    /// What happened.
    pub action: MouseAction,
}

/// A `KS_EXTRA` code and the mouse event it is.
struct MouseCode {
    code: u8,
    event: MouseEvent,
}

const fn mouse_code(code: u8, button: Option<MouseButton>, action: MouseAction) -> MouseCode {
    MouseCode {
        code,
        event: MouseEvent { button, action },
    }
}

/// Every mouse key with a button or a motion in it. The scroll wheel is
/// not here: its keys are commands, not button events.
static MOUSE_CODES: [MouseCode; 17] = {
    use MouseAction::{Drag, Press, Release};
    use MouseButton::{Left, Middle, Right, X1, X2};
    [
        mouse_code(KE_LEFTMOUSE, Some(Left), Press),
        mouse_code(KE_LEFTDRAG, Some(Left), Drag),
        mouse_code(KE_LEFTRELEASE, Some(Left), Release),
        mouse_code(KE_MIDDLEMOUSE, Some(Middle), Press),
        mouse_code(KE_MIDDLEDRAG, Some(Middle), Drag),
        mouse_code(KE_MIDDLERELEASE, Some(Middle), Release),
        mouse_code(KE_RIGHTMOUSE, Some(Right), Press),
        mouse_code(KE_RIGHTDRAG, Some(Right), Drag),
        mouse_code(KE_RIGHTRELEASE, Some(Right), Release),
        mouse_code(KE_X1MOUSE, Some(X1), Press),
        mouse_code(KE_X1DRAG, Some(X1), Drag),
        mouse_code(KE_X1RELEASE, Some(X1), Release),
        mouse_code(KE_X2MOUSE, Some(X2), Press),
        mouse_code(KE_X2DRAG, Some(X2), Drag),
        mouse_code(KE_X2RELEASE, Some(X2), Release),
        // A drag with no click before it.
        mouse_code(KE_MOUSEMOVE, None, Drag),
        // A release with no click before it.
        mouse_code(KE_IGNORE, None, Release),
    ]
};

impl Key {
    /// The mouse event this key is, for a key already known to be a mouse
    /// key; `None` when it is none of them.
    ///
    /// The answer is read off the third byte of the key's encoding alone,
    /// as upstream's is, without checking that the second is `KS_EXTRA`. So
    /// a key that is not a mouse key at all can still get an answer: `<F5>`
    /// is `K_SPECIAL k 5`, and `5` is also the code of `<Ignore>`.
    ///
    /// ```
    /// use keys::{Key, MouseAction, MouseButton, SpecialKey};
    ///
    /// let event = Key::from(SpecialKey::Rightdrag).mouse_event().unwrap();
    /// assert_eq!(event.button, Some(MouseButton::Right));
    /// assert_eq!(event.action, MouseAction::Drag);
    /// assert_eq!(Key::from(SpecialKey::Up).mouse_event(), None);
    /// ```
    pub fn mouse_event(self) -> Option<MouseEvent> {
        let code = self.termcap_name()[1];
        MOUSE_CODES
            .iter()
            .find(|m| m.code == code)
            .map(|m| m.event.clone())
    }
}
