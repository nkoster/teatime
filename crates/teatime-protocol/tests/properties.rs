use proptest::prelude::*;
use teatime_protocol::{
    FrameReader, Incoming, LayoutNode, MAX_COLS, MAX_CWD, MAX_INPUT, MAX_PANES_PER_WINDOW,
    MAX_ROWS, MAX_TITLE, Message, SessionDetail, SessionLayout, Size, SplitAxis, WindowLayout,
};

proptest! {
    #[test]
    fn input_and_resize_encode_only_supported_wire_lengths(
        data in prop::collection::vec(any::<u8>(), 0..MAX_INPUT + 32),
        rows in 0..MAX_ROWS + 4,
        cols in 0..MAX_COLS + 4,
    ) {
        let input = Message::Input(data.clone());
        assert_eq!(input.encode().is_ok(), (1..=MAX_INPUT).contains(&data.len()));
        if let Ok(frame) = input.encode() {
            prop_assert_eq!(u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize, frame.len() - 4);
            prop_assert_eq!(Message::decode(&frame[4..], Incoming::Requests).unwrap(), input);
        }
        if let Ok(size) = Size::new(rows, cols) {
            let message = Message::Resize(size);
            let frame = message.encode().unwrap();
            prop_assert_eq!(Message::decode(&frame[4..], Incoming::Requests).unwrap(), message);
        }
    }

    #[test]
    fn layout_roundtrip_preserves_active_panes_and_rejects_bad_ids(
        splits in prop::collection::vec((any::<bool>(), 150u16..=850), 0..MAX_PANES_PER_WINDOW),
        bad in any::<bool>(),
    ) {
        let leaf = |pane_id| LayoutNode::Leaf { pane_id, pid: pane_id, attachments: 0 };
        let mut root = leaf(1);
        for (index, (vertical, share_milli)) in splits.into_iter().enumerate() {
            root = LayoutNode::Split {
                axis: if vertical { SplitAxis::Vertical } else { SplitAxis::Horizontal },
                share_milli,
                first: Box::new(root),
                second: Box::new(leaf(index as u32 + 2)),
            };
        }
        let message = Message::Layout(SessionLayout {
            session: "test".parse().unwrap(),
            active_window: 7,
            windows: vec![WindowLayout {
                id: 7, title: "layout".into(), active_pane: if bad { 500 } else { 1 }, root,
            }],
        });
        if bad {
            prop_assert!(message.encode().is_err());
        } else {
            let frame = message.encode().unwrap();
            prop_assert_eq!(
                Message::decode(&frame[4..], Incoming::Responses).unwrap(),
                message
            );
            let mut invalid = frame;
            // session length + "test" precede the active window ID.
            invalid[10..14].copy_from_slice(&0u32.to_be_bytes());
            prop_assert!(Message::decode(&invalid[4..], Incoming::Responses).is_err());
        }
    }

    #[test]
    fn a_valid_input_after_a_record_roundtrips_with_production_framing(
        size in 1usize..256,
        data in prop::collection::vec(any::<u8>(), 1..256),
    ) {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let frames = [Message::Input(vec![42; size]), Message::Input(data)];
        let bytes: Vec<_> = frames.iter().flat_map(|frame| frame.encode().unwrap()).collect();
        let mut reader = FrameReader::new(bytes.as_slice(), Incoming::Requests);
        runtime.block_on(async {
            for frame in frames {
                assert_eq!(reader.read().await.unwrap(), Some(frame));
            }
            assert!(reader.read().await.unwrap().is_none());
        });
    }

    #[test]
    fn session_details_roundtrip_only_valid_sanitized_entries(
        windows in 0u8..=4,
        panes in 0u8..=8,
        attachments in any::<u16>(),
        age_secs in any::<u64>(),
        title in "[a-zA-Z0-9 _-]{0,70}",
        cwd in "[a-zA-Z0-9/_-]{0,270}",
    ) {
        let detail = SessionDetail {
            name: "sess-1".parse().unwrap(),
            pid: 1234,
            windows,
            panes,
            attachments,
            age_secs,
            title: title.clone(),
            cwd: cwd.clone(),
        };
        let valid = windows >= 1
            && panes >= windows
            && title.len() <= MAX_TITLE
            && cwd.len() <= MAX_CWD;
        let msg = Message::SessionDetails(vec![detail]);
        assert_eq!(msg.encode().is_ok(), valid);
        if let Ok(frame) = msg.encode() {
            prop_assert_eq!(
                Message::decode(&frame[4..], Incoming::Responses).unwrap(),
                msg
            );
        }
    }

    #[test]
    fn rename_and_session_created_roundtrip(
        old in "[a-zA-Z0-9._-]{1,64}",
        new in "[a-zA-Z0-9._-]{1,64}",
    ) {
        let old_name: teatime_protocol::Name = old.parse().unwrap();
        let new_name: teatime_protocol::Name = new.parse().unwrap();
        let rename = Message::RenameSession {
            old: old_name,
            new: new_name.clone(),
        };
        let frame = rename.encode().unwrap();
        prop_assert_eq!(
            Message::decode(&frame[4..], Incoming::Requests).unwrap(),
            rename
        );
        let created = Message::SessionCreated(new_name);
        let frame = created.encode().unwrap();
        prop_assert_eq!(
            Message::decode(&frame[4..], Incoming::Responses).unwrap(),
            created
        );
    }
}

#[test]
fn rejects_terminal_controls_outside_the_display_projection() {
    for ansi in [
        "clipboard\x1b]52;c;dGVzdA==\x07",
        "\x1bPexample\x1b\\",
        "\x1b[6n",
        "\x1b[3J",
        "\x1b[?1049l",
        "\x1b[",
        "escaped\u{9d}control",
    ] {
        let wire = Message::Snapshot {
            seq: 0,
            size: Size::DEFAULT,
            ansi: ansi.into(),
        }
        .encode()
        .unwrap();
        assert!(Message::decode(&wire[4..], Incoming::Responses).is_err());
    }
    let wire = Message::ScrollbackSlice {
        total_lines: 1,
        offset: 0,
        rows: vec!["\x1b[2J".into()],
    }
    .encode()
    .unwrap();
    assert!(Message::decode(&wire[4..], Incoming::Responses).is_err());
    teatime_protocol::validate_display_ansi("\x1b[38;2;1;2;3m界\x1b[m\r\n\x1b[?2004h").unwrap();
}
