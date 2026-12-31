//! While either computer is lending inputs, both keep their own desktop cursor.
//! The existing hooks suppress only outgoing events. No cursor grab or edge warp.

use super::*;
use crate::config::{InputRequest, new_id};

#[derive(Default)]
pub(super) struct Pins {
    pub ticket: Option<String>,
    pub sending: Inputs,
    pub receiving: Inputs,
    // After the target has released a press, swallow repeats and the physical up here.
    pub released_keys: HashSet<u16>,
    pub forwarded_buttons: HashSet<Button>,
}

impl Pins {
    pub fn active(&self) -> bool {
        self.sending.any() || self.receiving.any()
    }
}

impl Core {
    pub(super) fn input_request(&self, st: &mut State, request: &InputRequest) {
        if st.pins.ticket.as_ref() != Some(&request.ticket) {
            return;
        }
        if request.return_all {
            self.return_inputs(st);
        } else {
            self.send_inputs(st, request.send);
        }
    }

    /// End the old automatic session once, including click-based keyboard sharing.
    /// A Pin in either direction supersedes Enter, Leave and Focus.
    fn begin_pinning(&self, st: &mut State) {
        if st.pins.active() {
            return;
        }
        st.pins.released_keys.extend(st.forwarded_keys.drain());
        if self.mode.load(Ordering::SeqCst) == REMOTE {
            self.come_home(st, 0.5);
        }
        self.mode.store(LOCAL, Ordering::SeqCst);
        self.release_injected(st);
        st.clipboard_generation += 1;
        st.keyboard_claimed = false;
        st.keys_to_peer = false;
        st.local_motion = 0.0;
        st.push = EdgePush::default();
    }

    pub(super) fn send_inputs(&self, st: &mut State, send: Inputs) {
        st.pins.ticket = Some(new_id());
        if send == st.pins.sending {
            return;
        }
        self.begin_pinning(st);
        if !send.keyboard {
            st.pins.released_keys.extend(st.forwarded_keys.drain());
        }
        if send.pointer != st.pins.sending.pointer {
            st.shake = Shake::default();
        }
        st.pins.sending = send;
        st.last_switch = Instant::now();
        st.send(Msg::Pin(send));
    }

    pub(super) fn receive_inputs(&self, st: &mut State, receive: Inputs) {
        let previous = st.pins.receiving;
        if receive == previous {
            return;
        }
        self.begin_pinning(st);
        if previous.keyboard && !receive.keyboard {
            self.release_keys(st);
        }
        if previous.pointer && !receive.pointer {
            self.release_buttons(st);
        }
        if receive.pointer && !previous.pointer {
            st.blocked_since = None;
            self.refresh_displays(st);
            let p = platform::cursor_position();
            st.cur = geom::clamp_near(&st.displays, p, p);
        }
        st.pins.receiving = receive;
        st.last_switch = Instant::now();
    }

    pub(super) fn return_inputs(&self, st: &mut State) {
        // An in-flight pin update must not undo a panel or emergency return.
        st.recovery_until = Instant::now() + RECOVERY_PAUSE;
        self.send_inputs(st, Inputs::default());
        if st.pins.receiving.any() {
            self.release_injected_deferred(st);
            self.receive_inputs(st, Inputs::default());
            st.send(Msg::ReturnInputs);
        }
    }
}

#[cfg(test)]
mod tests;
