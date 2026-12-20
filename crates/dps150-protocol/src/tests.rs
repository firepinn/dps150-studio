// SPDX-License-Identifier: GPL-3.0-only

use super::*;

/// A device frame.
fn device(register: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![DEVICE, kind::READ, register, payload.len() as u8];
    f.extend_from_slice(payload);
    f.push(checksum(register, payload));
    f
}

fn status_payload() -> Vec<u8> {
    let mut p = Vec::new();
    let mut floats = vec![20.1f32, 12.0, 1.2, 11.98, 0.75, 8.98, 31.5];
    for m in 1..=6 {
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
    assert_eq!(p.len(), decode::STATUS_LEN);
    p
}

#[test]
fn host_frames_match_the_published_examples() {
    // Examples from cho45's FNIRSI_DPS-150_Protocol.md.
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
fn baud_codes() {
    assert_eq!(
        set_baud(115_200),
        Some(vec![0xF1, 0xB0, 0x00, 0x01, 0x05, 0x06])
    );
    assert_eq!(set_baud(9600).unwrap()[4], 1);
    assert_eq!(set_baud(12345), None);
}

#[test]
fn memory_registers() {
    assert_eq!(memory_register(1, true), 0xC5);
    assert_eq!(memory_register(1, false), 0xC6);
    assert_eq!(memory_register(6, false), 0xD0);
    // Slots outside 1..=6 clamp instead of wrapping.
    assert_eq!(memory_register(0, true), memory_register(1, true));
    assert_eq!(memory_register(255, false), memory_register(6, false));
}

#[test]
fn decodes_a_status_frame() {
    let mut d = Decoder::new();
    let r = d.push(&device(reg::STATUS, &status_payload()));
    let [Report::Status(s)] = r.as_slice() else {
        panic!("{r:?}")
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
    assert_eq!(s.limit_max, [31.0, 5.2, 155.0, 80.0, 30.0]);
}

#[test]
fn frames_split_over_reads_are_reassembled() {
    let mut bytes = device(reg::STATUS, &status_payload());
    bytes.extend(device(
        reg::OUTPUT,
        &[1.0f32, 2.0, 2.0].map(f32::to_le_bytes).concat(),
    ));
    let mut d = Decoder::new();
    let mut got = Vec::new();
    for chunk in bytes.chunks(7) {
        got.extend(d.push(chunk));
    }
    assert_eq!(got.len(), 2);
    assert!(matches!(got[0], Report::Status(_)));
    assert_eq!(got[1], Report::Output(1.0, 2.0, 2.0));
    assert_eq!(d.dropped(), 0);
}

#[test]
fn noise_and_bad_checksums_are_dropped() {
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
fn a_header_byte_at_the_end_waits_for_the_next_read() {
    let f = device(reg::PROTECTION, &[1]);
    let mut d = Decoder::new();
    assert!(d.push(&[0x55, f[0]]).is_empty());
    assert_eq!(d.push(&f[1..]), [Report::Protection(Protection::Ovp)]);
}

#[test]
fn a_checksum_like_a_header_byte_ends_its_frame() {
    // DB 01 14: register + length + payload = 0xF0, the header byte. A real
    // DPS-150 sends such frames.
    let f = device(reg::OUTPUT_ENABLE, &[0x14]);
    assert_eq!(f.last(), Some(&DEVICE));
    let mut d = Decoder::new();
    assert_eq!(d.push(&f), [Report::OutputOn(true)]);
    let next = device(reg::TEMPERATURE, &30.5f32.to_le_bytes());
    assert_eq!(d.push(&next), [Report::Temperature(30.5)]);
    assert_eq!(d.dropped(), 0);
}

#[test]
fn short_payloads_are_not_misread() {
    let mut d = Decoder::new();
    assert_eq!(
        d.push(&device(reg::STATUS, &[1, 2, 3])),
        [Report::Other {
            register: reg::STATUS,
            payload: vec![1, 2, 3]
        }]
    );
    assert!(matches!(
        d.push(&device(reg::OUTPUT, &[0; 4]))[0],
        Report::Other { .. }
    ));
}

#[test]
fn text_reports() {
    let mut d = Decoder::new();
    assert_eq!(
        d.push(&device(reg::FIRMWARE, b"V1.2\0")),
        [Report::Firmware("V1.2".into())]
    );
}
