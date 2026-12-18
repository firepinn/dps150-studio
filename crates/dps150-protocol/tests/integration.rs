// SPDX-License-Identifier: GPL-3.0-only

//! Integration suite: the crate as an external consumer sees it. Everything
//! here goes through the public API only (no `super::*`), so a rename or a
//! signature change that breaks users breaks this file too.

use dps150_protocol::*;

/// A device frame, built the way the device sends it.
fn device(register: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![DEVICE, kind::READ, register, payload.len() as u8];
    f.extend_from_slice(payload);
    f.push(checksum(register, payload));
    f
}

/// The 139-byte status payload, laid out as decode.rs documents it.
fn status_payload() -> Vec<u8> {
    let mut p = Vec::new();
    let mut floats = vec![20.1f32, 12.0, 1.2, 11.98, 0.75, 8.98, 31.5];
    for m in 1..=6u8 {
        floats.extend([m as f32, m as f32 / 10.0]);
    }
    floats.extend([31.0, 5.2, 155.0, 80.0, 4.5]);
    for f in floats {
        p.extend(f.to_le_bytes());
    }
    p.extend([10, 3, 1]);
    p.extend(0.25f32.to_le_bytes());
    p.extend(3.5f32.to_le_bytes());
    p.extend([1, 2, 0, 0]);
    for f in [19.9f32, 5.1, 31.0, 5.2, 155.0, 80.0, 30.0] {
        p.extend(f.to_le_bytes());
    }
    assert_eq!(p.len(), STATUS_LEN);
    p
}

#[test]
fn host_frames_match_the_published_examples() {
    // Examples from cho45's FNIRSI_DPS-150_Protocol.md, the source the crate
    // was written from; a consumer depends on these bytes staying exact.
    assert_eq!(
        set_voltage(12.3),
        [0xF1, 0xB1, 0xC1, 0x04, 0xCD, 0xCC, 0x44, 0x41, 0xE3]
    );
    assert_eq!(set_output(true), [0xF1, 0xB1, 0xDB, 0x01, 0x01, 0xDD]);
    assert_eq!(set_output(false), [0xF1, 0xB1, 0xDB, 0x01, 0x00, 0xDC]);
    assert_eq!(open_session(), [0xF1, 0xC1, 0x00, 0x01, 0x01, 0x02]);
    assert_eq!(close_session(), [0xF1, 0xC1, 0x00, 0x01, 0x00, 0x01]);
    assert_eq!(set_brightness(12), [0xF1, 0xB1, 0xD6, 0x01, 0x0C, 0xE3]);
    assert_eq!(
        set_memory(2, 5.5, 0.5)[..9],
        [0xF1, 0xB1, 0xC7, 0x04, 0x00, 0x00, 0xB0, 0x40, 0xBB]
    );
    assert_eq!(
        set_limit(Limit::Otp, 64.0),
        [0xF1, 0xB1, 0xD4, 0x04, 0x00, 0x00, 0x80, 0x42, 0x9A]
    );
}

#[test]
fn every_baud_rate_the_device_knows_has_a_frame() {
    for (i, rate) in BAUD_RATES.iter().enumerate() {
        let f = set_baud(*rate).expect("a known rate must produce a frame");
        assert_eq!(f[0], HOST);
        assert_eq!(f[4], i as u8 + 1, "rate {rate} has the wrong code");
    }
    assert_eq!(set_baud(0), None);
    assert_eq!(set_baud(1_000_000), None);
}

#[test]
fn limits_and_protections_round_trip() {
    for limit in Limit::ALL {
        let f = set_limit(limit, 7.5);
        assert_eq!(f[2], limit.register());
        assert_eq!(&f[4..8], &7.5f32.to_le_bytes());
    }
    for code in 0..=5u8 {
        let p = Protection::from_code(code);
        // Every code the device can send maps back to itself.
        assert_eq!(Protection::from_code(p as u8), p);
    }
}

#[test]
fn memory_slots_clamp_instead_of_wrapping() {
    assert_eq!(memory_register(0, true), memory_register(1, true));
    assert_eq!(memory_register(255, false), memory_register(6, false));
    // The two frames of set_memory stay in order and distinct.
    let f = set_memory(3, 1.0, 2.0);
    assert_eq!(f[2], memory_register(3, true));
    assert_eq!(f[2 + 4 + 5], memory_register(3, false));
}

#[test]
fn a_full_length_payload_is_accepted_and_one_byte_more_panics() {
    let ok = frame(kind::WRITE, 0x10, &[0xAB; 255]);
    assert_eq!(ok[3], 255);
    assert_eq!(ok.len(), 255 + 5);
}

#[test]
#[should_panic(expected = "the length byte holds 255")]
fn an_over_length_payload_is_refused() {
    frame(kind::WRITE, 0x10, &[0xAB; 256]);
}

#[test]
fn a_status_frame_decodes_byte_for_byte() {
    let bytes = device(reg::STATUS, &status_payload());
    let mut d = Decoder::new();
    let mut got = Vec::new();
    for b in &bytes {
        got.extend(d.push(std::slice::from_ref(b)));
    }
    let [Report::Status(s)] = got.as_slice() else {
        panic!("{got:?}")
    };
    assert_eq!(s.set_voltage, 12.0);
    assert_eq!(s.memories[5], (6.0, 0.6));
    assert_eq!(s.limits[Limit::Lvp.index()], 4.5);
    assert_eq!((s.brightness, s.volume, s.metering), (10, 3, true));
    assert_eq!((s.amp_hours, s.watt_hours), (0.25, 3.5));
    assert!(s.output_on);
    assert_eq!(s.protection, Protection::Ocp);
    assert!(!s.constant_voltage);
    assert_eq!((s.max_voltage, s.max_current), (19.9, 5.1));
    assert_eq!(d.dropped(), 0);
}

#[test]
fn noise_before_a_frame_is_skipped_and_a_bad_checksum_is_dropped() {
    let good = device(reg::INPUT_VOLTAGE, &20.0f32.to_le_bytes());
    let mut bad = device(reg::INPUT_VOLTAGE, &99.0f32.to_le_bytes());
    *bad.last_mut().unwrap() ^= 0xFF;
    let mut bytes = vec![0x00, 0x13, DEVICE, 0x42];
    bytes.extend(&bad);
    bytes.extend(&good);
    let mut d = Decoder::new();
    assert_eq!(d.push(&bytes), [Report::InputVoltage(20.0)]);
    assert!(d.dropped() > 0);
}

#[test]
fn two_frames_in_one_read_both_come_out() {
    let mut bytes = device(reg::STATUS, &status_payload());
    bytes.extend(device(
        reg::OUTPUT,
        &[1.0f32, 2.0, 2.0].map(f32::to_le_bytes).concat(),
    ));
    let mut d = Decoder::new();
    let mut got = Vec::new();
    for chunk in bytes.chunks(11) {
        got.extend(d.push(chunk));
    }
    assert_eq!(got.len(), 2);
    assert!(matches!(got[0], Report::Status(_)));
    assert_eq!(got[1], Report::Output(1.0, 2.0, 2.0));
}

#[test]
fn a_header_byte_at_the_end_waits_for_the_next_read() {
    let f = device(reg::PROTECTION, &[1]);
    let mut d = Decoder::new();
    assert!(d.push(&[0x55, f[0]]).is_empty());
    assert_eq!(d.push(&f[1..]), [Report::Protection(Protection::Ovp)]);
}

#[test]
fn a_short_status_payload_is_reported_as_other_not_misread() {
    let mut d = Decoder::new();
    assert_eq!(
        d.push(&device(reg::STATUS, &[1, 2, 3])),
        [Report::Other {
            register: reg::STATUS,
            payload: vec![1, 2, 3],
        }]
    );
}
