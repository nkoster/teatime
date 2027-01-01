#![no_main]

use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use libfuzzer_sys::fuzz_target;
use teatime_protocol::{
    ALTERNATE_SCREEN, EXTENDED_SGR, FrameReader, Incoming, KEYBOARD_MODES, Message,
};

fuzz_target!(|input: &[u8]| {
    for (direction, capabilities) in [
        (Incoming::Requests, 0),
        (Incoming::Responses, 0),
        (
            Incoming::Responses,
            EXTENDED_SGR | KEYBOARD_MODES | ALTERNATE_SCREEN,
        ),
    ] {
        let mut reader = FrameReader::new(input, direction);
        reader.set_capabilities(capabilities);
        let mut cx = Context::from_waker(Waker::noop());
        // A byte slice is an immediately ready AsyncRead. Test the production frame reader.
        for _ in 0..32 {
            match pin!(reader.read()).poll(&mut cx) {
                Poll::Ready(Ok(Some(message))) => {
                    let canonical = message.encode().expect("decoded frame must be encodable");
                    assert_eq!(
                        Message::decode_with_capabilities(&canonical[4..], direction, capabilities)
                            .unwrap(),
                        message
                    );
                }
                Poll::Ready(Ok(None) | Err(_)) => break,
                Poll::Pending => unreachable!("byte slice reads cannot pend"),
            }
        }
        // Exercise payload decoding independently of the length prefix for shallow mutations.
        if let Ok(message) = Message::decode_with_capabilities(input, direction, capabilities) {
            let frame = message.encode().expect("decoded payload must be encodable");
            assert_eq!(
                Message::decode_with_capabilities(&frame[4..], direction, capabilities).unwrap(),
                message
            );
        }
    }
});
