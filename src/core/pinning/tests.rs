use super::*;
use crate::core::tests::{connected, nearly_across};
use crossbeam_channel::Receiver;

const POINTER: Inputs = Inputs { pointer: true, keyboard: false };
const KEYBOARD: Inputs = Inputs { pointer: false, keyboard: true };
const BOTH: Inputs = Inputs { pointer: true, keyboard: true };
const NONE: Inputs = Inputs { pointer: false, keyboard: false };

fn request(core: &Core, send: Inputs, return_all: bool) -> Config {
    let mut cfg = core.cfg.read().unwrap().clone();
    cfg.input_request = Some(InputRequest { ticket: core.status().input_ticket.unwrap(), send, return_all });
    let cfg: Config = toml::from_str(&toml::to_string(&cfg).unwrap()).unwrap();
    core.reload(cfg.clone());
    cfg
}

fn relay(rx: &Receiver<Msg>, target: &Core) {
    for msg in rx.try_iter() {
        target.on_remote(msg);
    }
}

fn key(hid: u16, down: bool) -> LocalEvent {
    LocalEvent::Key { hid, down }
}

fn button(down: bool) -> LocalEvent {
    LocalEvent::Button { button: Button::Left, down }
}

fn escape(core: &Core, keyboard_pinned: bool) {
    for hid in [0xE0, 0xE2] {
        assert_eq!(core.on_local_input(key(hid, true)), keyboard_pinned);
    }
    for down in [true, false] {
        assert!(core.on_local_input(key(keymap::HID_ESCAPE, down)));
    }
    for hid in [0xE2, 0xE0] {
        assert_eq!(core.on_local_input(key(hid, false)), keyboard_pinned);
    }
}

#[test]
fn pointer_only_shares_the_target_cursor_and_clamps_at_edges_without_stealing_keys() {
    let (pc, from_pc) = connected(true);
    let (mac, from_mac) = connected(true);
    request(&pc, POINTER, false);
    relay(&from_pc, &mac);
    assert_eq!(mac.status().receiving, POINTER);
    assert!(pc.forwards_input(false) && !pc.forwards_input(true));
    assert!(platform::events().is_empty(), "pinning must not move the cursor");
    pc.on_remote(Msg::Focus);
    mac.on_remote(Msg::Leave { ratio: 0.5, edge: false });
    for core in [&pc, &mac] {
        for down in [true, false] {
            assert!(!core.on_local_input(key(4, down)));
        }
    }
    let movement = LocalEvent::Move { x: 0.0, y: 0.0, dx: 1000.0, dy: -50.0 };
    assert!(pc.on_local_input(movement));
    relay(&from_pc, &mac);
    assert_eq!(platform::events(), [LocalEvent::Move { x: 799.0, y: 200.0, dx: 1000.0, dy: -50.0 }]);
    assert!(!mac.on_local_input(LocalEvent::Move { x: 50.0, y: 20.0, dx: -749.0, dy: -180.0 }));
    for down in [true, false] {
        assert!(!mac.on_local_input(button(down)));
    }
    let scroll = LocalEvent::Wheel { dx: 12.0, dy: -120.0 };
    for event in [button(true), scroll, button(false)] {
        assert!(pc.on_local_input(event));
    }
    relay(&from_pc, &mac);
    assert_eq!(platform::events(), [button(true), scroll, button(false)]);
    assert_eq!(mac.st.lock().unwrap().cur, (50.0, 20.0));
    assert!(from_mac.is_empty());
    escape(&pc, false);
    relay(&from_pc, &mac);
    assert_eq!((pc.status().sending, mac.status().receiving), (NONE, NONE));
}

#[test]
fn keyboard_only_ignores_local_clicks_and_crossings_and_can_be_returned_from_target() {
    let (mac, from_mac) = connected(true);
    let (pc, from_pc) = connected(true);
    assert!(!mac.on_local_input(key(5, true)));
    let stale = request(&mac, KEYBOARD, false);
    assert!(!mac.forwards_input(false) && mac.forwards_input(true));
    assert!(!mac.on_local_input(key(5, true)));
    assert!(!mac.on_local_input(key(5, false)));
    relay(&from_mac, &pc);
    for core in [&mac, &pc] {
        core.st.lock().unwrap().last_switch -= Duration::from_secs(1);
        assert!(!core.on_local_input(LocalEvent::Move { x: 800.0, y: 10.0, dx: 200.0, dy: 0.0 }));
        assert!(!core.on_local_input(button(true)));
        assert!(!core.on_local_input(button(false)));
        core.on_remote(Msg::Enter { ratio: 0.5, side: Side::Left });
        assert!(!core.status().controlled);
    }
    assert!(from_mac.is_empty() && from_pc.is_empty());
    assert!(mac.on_local_input(key(4, true)));
    relay(&from_mac, &pc);
    assert_eq!(platform::events(), [key(4, true)]);
    escape(&pc, false);
    assert_eq!(platform::events(), [key(4, false)]);
    relay(&from_pc, &mac);
    relay(&from_mac, &pc);
    mac.reload(stale);
    assert_eq!(mac.status().sending, NONE);
    assert!(mac.on_local_input(key(4, true)), "ignore repeat of released key");
    assert!(mac.on_local_input(key(4, false)));
    assert!(!mac.on_local_input(key(4, true)));
    assert!(from_mac.is_empty());
}

#[test]
fn two_way_pins_and_partial_release_do_not_interrupt_the_other_input() {
    let (a, from_a) = connected(true);
    let (b, from_b) = connected(true);
    request(&a, BOTH, false);
    request(&b, POINTER, false);
    relay(&from_a, &b);
    relay(&from_b, &a);
    assert_eq!((a.status().receiving, b.status().receiving), (POINTER, BOTH));
    assert!(a.on_local_input(key(4, true)));
    assert!(a.on_local_input(button(true)));
    assert!(b.on_local_input(button(true)));
    relay(&from_a, &b);
    relay(&from_b, &a);
    assert_eq!(platform::events(), [key(4, true), button(true), button(true)]);
    request(&a, KEYBOARD, false);
    relay(&from_a, &b);
    assert_eq!(platform::events(), [button(false)]);
    assert!(a.on_local_input(button(false)));
    assert!(b.st.lock().unwrap().injected_keys.contains_key(&4));
    request(&b, NONE, true);
    relay(&from_b, &a);
    relay(&from_a, &b);
    assert_eq!(platform::events(), [key(4, false), button(false)]);
    for core in [&a, &b] {
        assert_eq!((core.status().sending, core.status().receiving), (NONE, NONE));
    }
}

#[test]
fn disconnect_during_a_drag_releases_everything_and_cannot_replay_a_saved_pin() {
    let (owner, rx) = connected(true);
    let (target, _) = connected(true);
    let stale = request(&owner, BOTH, false);
    assert!(owner.on_local_input(button(true)));
    assert!(owner.on_local_input(key(4, true)));
    relay(&rx, &target);
    target.on_disconnect();
    owner.on_disconnect();
    assert_eq!(platform::events(), [button(true), key(4, true), key(4, false), button(false)]);
    assert!(owner.status().input_ticket.is_none());
    assert!(owner.on_local_input(button(false)));
    assert!(owner.on_local_input(key(4, false)));
    assert!(!owner.on_local_input(button(true)));
    assert!(!owner.on_local_input(button(false)));
    for can_pin in [false, true] {
        let (tx, rx) = crossbeam_channel::unbounded();
        owner.on_connect(Peer { can_pin, name: "New".into(), os: Os::Mac, side_hint: None, screens: vec![], layout: None, layout_time: 0 }, tx);
        assert!(matches!(rx.try_recv(), Ok(Msg::Link(_))), "its introduction");
        owner.reload(stale.clone());
        assert_eq!(owner.status().input_ticket.is_some(), can_pin);
        if !can_pin {
            owner.on_remote(Msg::Pin(BOTH));
            assert_eq!(owner.status().receiving, NONE);
        }
        assert!(!owner.on_local_input(key(5, true)));
        assert!(!owner.on_local_input(key(5, false)));
        assert!(rx.is_empty());
        owner.on_disconnect();
    }
}

#[test]
fn a_borrowed_modifier_is_released_after_crossing_to_the_same_peer() {
    let (owner, from_owner) = connected(true);
    let (target, from_target) = connected(false);
    owner.cfg.write().unwrap().clipboard = false;
    owner.st.lock().unwrap().side = Some(Side::Right);
    for down in [true, false] {
        target.on_local_input(button(down));
    }
    relay(&from_target, &owner);
    let shift = 0xE1;
    assert!(owner.on_local_input(key(shift, true)));
    relay(&from_owner, &target);
    assert!(target.st.lock().unwrap().injected_keys.contains_key(&shift));
    nearly_across(&owner);
    assert!(owner.on_local_input(LocalEvent::Move { x: 799.0, y: 10.0, dx: 5.0, dy: 0.0 }));
    relay(&from_owner, &target);
    assert!(target.status().controlled);
    assert!(owner.on_local_input(key(shift, false)));
    relay(&from_owner, &target);
    assert!(target.st.lock().unwrap().injected_keys.is_empty());
}

#[test]
fn a_delayed_pin_cannot_undo_a_hotkey_or_panel_return() {
    for hotkey in [true, false] {
        let (target, replies) = connected(true);
        target.on_remote(Msg::Pin(POINTER));
        if hotkey {
            escape(&target, false);
        } else {
            request(&target, NONE, true);
        }
        assert_eq!(replies.try_recv().unwrap(), Msg::ReturnInputs);
        target.on_remote(Msg::Pin(BOTH));
        target.on_remote(Msg::Key { hid: 4, down: true });
        assert_eq!(target.status().receiving, NONE);
        assert!(platform::events().is_empty());
        assert_eq!(replies.try_recv().unwrap(), Msg::ReturnInputs);
        target.on_remote(Msg::Pin(NONE));
        assert!(replies.is_empty());
        target.st.lock().unwrap().recovery_until -= RECOVERY_PAUSE;
        target.on_remote(Msg::Pin(BOTH));
        assert_eq!(target.status().receiving, BOTH);
    }
}

#[test]
fn pinning_ends_a_previous_crossing_and_hotkey_restores_automatic_switching() {
    let (a, rx) = connected(true);
    let (b, _) = connected(true);
    a.cfg.write().unwrap().clipboard = false;
    let crossing = LocalEvent::Move { x: 799.0, y: 10.0, dx: 180.0, dy: 0.0 };
    nearly_across(&a);
    assert!(a.on_local_input(crossing));
    relay(&rx, &b);
    assert!(a.status().controlling && b.status().controlled);
    request(&a, BOTH, false);
    relay(&rx, &b);
    assert!(!a.status().controlling && !b.status().controlled);
    escape(&a, true);
    relay(&rx, &b);
    assert_eq!((a.status().sending, b.status().receiving), (NONE, NONE));
    assert!(b.st.lock().unwrap().injected_keys.is_empty());
    nearly_across(&a);
    assert!(!a.on_local_input(crossing), "honor the emergency pause");
    a.st.lock().unwrap().recovery_until -= RECOVERY_PAUSE;
    a.st.lock().unwrap().last_switch -= Duration::from_secs(1);
    nearly_across(&a);
    assert!(a.on_local_input(crossing));
    assert!(matches!(rx.try_recv(), Ok(Msg::Enter { .. })));
}

#[test]
fn shaking_a_pinned_pointer_releases_it_without_a_keyboard_or_peer_response() {
    let (source, rx) = connected(false);
    request(&source, POINTER, false);
    assert_eq!(rx.try_recv().unwrap(), Msg::Pin(POINTER));
    drop(rx);
    let shake = || {
        for dx in [150.0, -150.0, 150.0, -150.0, 150.0] {
            assert!(source.on_local_input(LocalEvent::Move { x: 0.0, y: 0.0, dx, dy: 0.0 }));
        }
    };
    shake();
    assert_eq!(source.status().sending, POINTER, "the peer still answers");
    source.st.lock().unwrap().shake = Shake::default();
    *source.heard.lock().unwrap() -= SILENT;
    shake();
    assert!(!source.is_remote());
    assert_eq!(source.status().sending, NONE);
    assert!(!source.on_local_input(button(true)));
}

#[test]
fn a_pinned_shortcut_releases_the_original_modifier_even_if_the_mapping_changes() {
    let (core, _) = connected(true);
    let other = if Os::current() == Os::Mac { Os::Windows } else { Os::Mac };
    core.st.lock().unwrap().peer.as_mut().unwrap().os = other;
    core.on_remote(Msg::Pin(KEYBOARD));
    core.on_remote(Msg::Key { hid: 0xE0, down: true });
    core.on_remote(Msg::Button { button: Button::Left, down: true });
    core.on_remote(Msg::Wheel { dx: 0.0, dy: 100.0 });
    let mut cfg = core.cfg.read().unwrap().clone();
    cfg.swap_ctrl_cmd = false;
    core.reload(cfg);
    core.on_remote(Msg::Key { hid: 0xE0, down: false });
    assert_eq!(platform::events(), [key(0xE3, true), key(0xE3, false)]);
}

#[test]
fn changing_pairing_releases_both_directions_before_the_socket_closes() {
    let (core, rx) = connected(true);
    let mut cfg = request(&core, BOTH, false);
    core.on_remote(Msg::Pin(POINTER));
    core.on_remote(Msg::Button { button: Button::Left, down: true });
    assert_eq!(core.using_peer(), Some(false), "pinning should not redirect AirDrop");
    cfg.code = crate::config::new_code();
    core.reload(cfg);
    assert_eq!(platform::events(), [button(true), button(false)]);
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Msg::Pin(BOTH), Msg::Pin(NONE), Msg::ReturnInputs]);
    assert!(core.status().input_ticket.is_none());
    assert!(!core.on_local_input(key(4, true)));
    assert!(!core.on_local_input(button(true)));
}
