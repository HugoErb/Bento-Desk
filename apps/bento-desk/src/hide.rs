//! Decisions about hiding every desktop icon with Explorer's "hide icons"
//! flag. Pure logic, unit tested.
//!
//! Windows keeps that flag across restarts of Explorer and of the computer,
//! and "Show desktop icons" of the desktop menu uses the same one. A marker
//! saved in `layouts.json` tells who hid the icons: it is written before
//! Bento Desk hides them and cleared only once they are shown again. Without
//! the marker the user hid them, and only an explicit request shows them.

/// What to ask Explorer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Save the marker, then hide the icons.
    MarkAndHide,
    /// Hide the icons, the marker is already saved.
    Hide,
    Show,
}

/// Bento Desk wants the icons hidden. `hidden_now` is their real state.
pub fn on_hide(marker: bool, hidden_now: bool) -> Action {
    match (marker, hidden_now) {
        // Sent even if they are hidden: a command to show them may be on
        // its way.
        (true, _) => Action::Hide,
        (false, true) => Action::Nothing,
        (false, false) => Action::MarkAndHide,
    }
}

/// A reason to hide the icons ended. `wanted`: another one remains.
pub fn on_release(marker: bool, wanted: bool) -> Action {
    if marker && !wanted {
        Action::Show
    } else {
        Action::Nothing
    }
}

/// Connected to Explorer: first start, or after `TaskbarCreated`.
pub fn on_connected(marker: bool, wanted: bool, hidden_now: bool) -> Action {
    if wanted {
        on_hide(marker, hidden_now)
    } else {
        on_release(marker, wanted)
    }
}

/// Value of the marker once Explorer has shown the icons. It stays when
/// they were asked to be hidden again in the meantime.
pub fn marker_after_shown(marker: bool, wanted: bool) -> bool {
    marker && wanted
}

/// Whether the menu "Hide or show the desktop" is checked, so that one
/// click shows the icons. A short display transition does not count.
pub fn desktop_hidden(
    quick_hidden: bool,
    transition: bool,
    marker: bool,
    hidden_now: bool,
) -> bool {
    quick_hidden || (hidden_now && !(transition && marker))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Bento Desk and Windows, reduced to the hidden state of the icons.
    #[derive(Default)]
    struct Desk {
        /// Flag kept by Windows.
        hidden: bool,
        /// Marker in `layouts.json`.
        marker: bool,
        // Memory of the app, lost when it stops.
        transition: bool,
        quick: bool,
        /// Explorer refuses to change the flag.
        broken: bool,
    }

    impl Desk {
        fn wanted(&self) -> bool {
            self.transition || self.quick
        }

        fn apply(&mut self, a: Action) {
            match a {
                Action::Nothing => {}
                Action::MarkAndHide => {
                    self.marker = true;
                    self.hidden = true;
                }
                Action::Hide => self.hidden = true,
                Action::Show if self.broken => {}
                Action::Show => {
                    self.hidden = false;
                    self.marker = marker_after_shown(self.marker, self.wanted());
                }
            }
        }

        fn begin_transition(&mut self) {
            self.transition = true;
            self.apply(on_hide(self.marker, self.hidden));
        }

        fn end_transition(&mut self) {
            if std::mem::take(&mut self.transition) {
                self.apply(on_release(self.marker, self.wanted()));
            }
        }

        fn quick_hide(&mut self) {
            self.quick = true;
            self.apply(on_hide(self.marker, self.hidden));
        }

        fn quick_show(&mut self) {
            if std::mem::take(&mut self.quick) {
                self.apply(on_release(self.marker, self.wanted()));
            }
        }

        /// `TaskbarCreated`, or the app killed: the memory is lost.
        fn forget(&mut self) {
            self.transition = false;
            self.quick = false;
        }

        fn connect(&mut self) {
            self.apply(on_connected(self.marker, self.wanted(), self.hidden));
        }

        fn menu(&self) -> bool {
            desktop_hidden(self.quick, self.transition, self.marker, self.hidden)
        }
    }

    #[test]
    fn transition_hides_then_shows() {
        let mut d = Desk::default();
        d.begin_transition();
        assert!(d.hidden && d.marker);
        d.end_transition();
        assert!(!d.hidden && !d.marker);
    }

    #[test]
    fn transition_cut_by_an_explorer_restart() {
        let mut d = Desk::default();
        d.begin_transition();
        d.forget();
        d.end_transition();
        assert!(d.hidden);
        d.connect();
        assert!(!d.hidden && !d.marker);
    }

    #[test]
    fn several_taskbar_created_in_a_row() {
        let mut d = Desk::default();
        d.begin_transition();
        for _ in 0..3 {
            d.forget();
        }
        d.connect();
        assert!(!d.hidden && !d.marker);
        // One transition and one reconnection for each message.
        for _ in 0..3 {
            d.begin_transition();
            d.forget();
            d.connect();
            assert!(!d.hidden && !d.marker);
        }
    }

    #[test]
    fn app_killed_while_icons_are_hidden() {
        for hide in [Desk::begin_transition, Desk::quick_hide] {
            let mut d = Desk::default();
            hide(&mut d);
            assert!(d.hidden && d.marker);
            d.forget();
            d.connect();
            assert!(!d.hidden && !d.marker);
        }
    }

    #[test]
    fn icons_hidden_by_the_user_stay_hidden() {
        let mut d = Desk {
            hidden: true,
            ..Desk::default()
        };
        d.connect();
        assert!(d.hidden && !d.marker);
        d.begin_transition();
        assert!(!d.marker);
        d.end_transition();
        assert!(d.hidden && !d.marker);
        d.quick_hide();
        d.quick_show();
        assert!(d.hidden && !d.marker);
        d.begin_transition();
        d.forget();
        d.connect();
        assert!(d.hidden && !d.marker);
    }

    #[test]
    fn overlapping_reasons_show_after_the_last_one() {
        let mut d = Desk::default();
        d.begin_transition();
        d.quick_hide();
        d.end_transition();
        assert!(d.hidden && d.marker);
        d.quick_show();
        assert!(!d.hidden && !d.marker);
        d.begin_transition();
        d.quick_hide();
        d.quick_show();
        assert!(d.hidden && d.marker);
        d.end_transition();
        assert!(!d.hidden && !d.marker);
    }

    #[test]
    fn failed_show_keeps_the_marker() {
        let mut d = Desk::default();
        d.begin_transition();
        d.broken = true;
        d.end_transition();
        assert!(d.hidden && d.marker);
        d.broken = false;
        d.connect();
        assert!(!d.hidden && !d.marker);
    }

    #[test]
    fn hidden_again_before_the_answer_keeps_the_marker() {
        // The icons are marked: the new request must still be sent, because
        // the one that shows them is on its way.
        assert_eq!(on_hide(true, true), Action::Hide);
        assert_eq!(on_hide(true, false), Action::Hide);
        assert!(marker_after_shown(true, true));
        assert!(!marker_after_shown(true, false));
    }

    #[test]
    fn hide_asked_before_the_connection() {
        assert_eq!(on_connected(false, true, false), Action::MarkAndHide);
        assert_eq!(on_connected(true, true, false), Action::Hide);
        assert_eq!(on_connected(false, true, true), Action::Nothing);
    }

    #[test]
    fn menu_shows_the_real_state() {
        let mut d = Desk::default();
        assert!(!d.menu());
        d.quick_hide();
        assert!(d.menu());
        d.quick_show();
        assert!(!d.menu());
        // Hidden for a moment by a transition: not a hidden desktop.
        d.begin_transition();
        assert!(!d.menu());
        d.end_transition();
        // Hidden by the user, or left hidden by version 0.1.2.
        d.hidden = true;
        assert!(d.menu());
        d.begin_transition();
        assert!(d.menu());
    }
}
