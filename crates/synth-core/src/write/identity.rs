//! The identity a loader announces over MIDI: the request that asks for it and the judgement of
//! a reply.

const UNIVERSAL_REQUEST: [u8; 6] = [0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7];

pub(super) enum Verdict {
    Match,
    /// Another device answered the Universal Identity Request.
    Other,
    /// Not an answer, or not the awaited one of a request of the maker.
    Ignored,
}

pub(super) fn request(midi: &osd::ExpectedMidi) -> Vec<u8> {
    match midi {
        osd::ExpectedMidi::Universal(_) => UNIVERSAL_REQUEST.to_vec(),
        osd::ExpectedMidi::Request(r) => r.request.clone(),
    }
}

pub(super) fn judge(midi: &osd::ExpectedMidi, message: &[u8]) -> Verdict {
    match midi {
        osd::ExpectedMidi::Universal(expected) => {
            let [0xF0, 0x7E, _, 0x06, 0x02, codes @ ..] = message else {
                return Verdict::Ignored;
            };
            let id = expected.manufacturer_id.as_slice();
            let Some(codes) = codes.strip_prefix(id) else {
                return Verdict::Other;
            };
            let family = codes.get(0..2);
            let member = codes.get(2..4);
            let same = expected.family.as_deref().is_none_or(|f| family == Some(f))
                && expected.member.as_deref().is_none_or(|m| member == Some(m));
            if same {
                Verdict::Match
            } else {
                Verdict::Other
            }
        }
        osd::ExpectedMidi::Request(expected) => {
            let Some(body) = message
                .strip_prefix(&[0xF0])
                .and_then(|b| b.strip_suffix(&[0xF7]))
            else {
                return Verdict::Ignored;
            };
            let read = match expected.unpack {
                Some(_) => match osd::decode(osd::Coding::Bits7LsbFirst, body) {
                    Ok(bytes) => bytes,
                    Err(_) => return Verdict::Ignored,
                },
                None => message.to_vec(),
            };
            let start = expected.reply.as_deref().unwrap_or_default();
            let starts = read.len() >= start.len()
                && start.iter().zip(&read).all(|(token, byte)| match token {
                    osd::FrameToken::Byte(b) => b == byte,
                    // `any`: one byte, whatever it is.
                    _ => true,
                });
            let holds = expected.reply_text.as_deref().is_none_or(|text| {
                read.windows(text.len().max(1))
                    .any(|w| w == text.as_bytes())
            });
            if starts && holds {
                Verdict::Match
            } else {
                Verdict::Ignored
            }
        }
    }
}

/// The awaited identity, in words.
pub(super) fn describe(expect: &osd::ExpectedIdentity) -> String {
    match (&expect.usb, &expect.midi) {
        (Some(usb), _) => format!("USB {:04x}:{:04x}", usb.vendor_id, usb.product_id),
        (_, Some(osd::ExpectedMidi::Universal(m))) => format!(
            "MIDI maker {:02X?} family {:02X?} member {:02X?}",
            m.manufacturer_id, m.family, m.member
        ),
        (_, Some(osd::ExpectedMidi::Request(r))) => format!(
            "a MIDI reply starting {:?} holding {:?}",
            r.reply, r.reply_text
        ),
        _ => "no identity".into(),
    }
}
