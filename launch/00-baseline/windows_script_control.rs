//! Keep both Servo IPC endpoints in the parent. Only the allowed value crosses the pipe.
use std::fs::File;
use std::io::{Read, Write};
use std::time::Instant;

use script_traits::ScriptThreadMessage;
use servo_base::generic_channel::{self, ReceiveError, TryReceiveError};
use servo_base::id::ScriptEventLoopId;
use servo_config::prefs::{self, PrefValue};

use super::{FRAME, Identity, MESSAGE, OK, TEXT_SIZE, WAIT, frame, identity_frame, wait_for_frame};
use crate::BAD_ID;
use crate::windows_frame::MAX;

const UPDATE: u8 = 8;
const SCRIPT_EXIT: u8 = 9;
const KEY: &str = "embedder_name";
const UPDATED: &str = "Volteia running";

fn preference(op: u8, (id, namespace): Identity, key: &str, value: &str) -> [u8; FRAME] {
    let mut bytes = [0; MAX];
    frame(
        op,
        namespace.0,
        postcard::to_slice(&(id, key, value), &mut bytes).unwrap(),
    )
}

pub fn parent(identity: Identity, input: &mut File, output: &mut File) {
    let (sender, receiver) = generic_channel::channel::<ScriptThreadMessage>().unwrap();
    let deadline = Instant::now() + WAIT;
    let mut exchange = |command: [u8; FRAME], expected: [u8; FRAME]| {
        output.write_all(&command).unwrap();
        wait_for_frame(input, deadline).unwrap();
        let mut reply = [0; FRAME];
        input.read_exact(&mut reply).unwrap();
        assert_eq!(reply, expected);
    };
    for value in [UPDATED, MESSAGE] {
        sender
            .send(ScriptThreadMessage::PreferencesUpdated(vec![(
                KEY.into(),
                PrefValue::Str(value.into()),
            )]))
            .unwrap();
        let Ok(ScriptThreadMessage::PreferencesUpdated(updates)) = receiver.try_recv_timeout(WAIT)
        else {
            panic!("missing script preference update")
        };
        let [(name, PrefValue::Str(text))] = updates.as_slice() else {
            panic!("unexpected script preference update")
        };
        exchange(
            preference(UPDATE, identity, name, text),
            preference(OK, identity, KEY, value),
        );
        if value == UPDATED {
            let mut wrong_namespace = preference(UPDATE, identity, KEY, MESSAGE);
            wrong_namespace[1] ^= 1;
            let mut trailing = preference(UPDATE, identity, KEY, MESSAGE);
            trailing[5] += 1;
            let mut oversized = trailing;
            oversized[5..9].copy_from_slice(&u32::MAX.to_le_bytes());
            for invalid in [
                preference(UPDATE, (ScriptEventLoopId::new(), identity.1), KEY, MESSAGE),
                wrong_namespace,
                preference(UPDATE, identity, "unknown", MESSAGE),
                trailing,
                oversized,
            ] {
                exchange(invalid, preference(BAD_ID, identity, KEY, UPDATED));
            }
        }
    }
    sender.send(ScriptThreadMessage::ExitScriptThread).unwrap();
    drop(sender);
    assert!(matches!(
        receiver.try_recv_timeout(WAIT),
        Ok(ScriptThreadMessage::ExitScriptThread)
    ));
    exchange(
        identity_frame(SCRIPT_EXIT, identity),
        identity_frame(OK, identity),
    );
    assert!(matches!(
        receiver.try_recv_timeout(WAIT),
        Err(TryReceiveError::ReceiveError(ReceiveError::Disconnected))
    ));
    println!("script_control=ok changes=2 rejected=5 script_exit_ack=true sender_closed=true");
}

pub fn child(identity: Identity, tx: &mut File, rx: &mut File) {
    let deadline = Instant::now() + WAIT;
    loop {
        wait_for_frame(rx, deadline).unwrap();
        let mut command = [0; FRAME];
        rx.read_exact(&mut command).unwrap();
        if command == identity_frame(SCRIPT_EXIT, identity) {
            assert_eq!(prefs::get().embedder_name, MESSAGE);
            assert_eq!(
                prefs::get().dom_testbinding_preference_value_string_test,
                "x".repeat(TEXT_SIZE)
            );
            tx.write_all(&identity_frame(OK, identity)).unwrap();
            return;
        }
        // Never decode arbitrary ScriptThreadMessage variants with embedded IPC handles.
        let size = u32::from_le_bytes(command[5..9].try_into().unwrap()) as usize;
        let status = if let Some(data) = command[9..].get(..size)
            && let Ok(((id, KEY, value), [])) =
                postcard::take_from_bytes::<(ScriptEventLoopId, &str, &str)>(data)
            && id == identity.0
            && command == preference(UPDATE, identity, KEY, value)
        {
            let mut current = prefs::get().clone();
            current.set_value(KEY, PrefValue::Str(value.into()));
            prefs::set(current);
            OK
        } else {
            BAD_ID
        };
        tx.write_all(&preference(
            status,
            identity,
            KEY,
            &prefs::get().embedder_name,
        ))
        .unwrap();
    }
}
