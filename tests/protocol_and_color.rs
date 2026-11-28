use std::f32::consts::PI;

use omarchy_luma::audio::{FFT_SIZE, MusicAnalyzer, SAMPLE_RATE};
use omarchy_luma::capture::grim::parse_ppm;
use omarchy_luma::color::{
    ColorSmoother, Hsv, RgbGrid, SampleRegion, extract_movie_hsv, hue_delta_deg, parse_color_spec,
};
use omarchy_luma::tuya::protocol::{
    CMD_CONTROL, CMD_DP_QUERY, PREFIX_55AA, SUFFIX_AA55, aes128_ecb_encrypt, decode_next_frame,
    derive_session_key, encode_v33, encode_v34, encode_v35,
};
use omarchy_luma::tuya::{TuyaVersion, discovery::parse_udp_beacon, encode_dp24, encode_dp28};

#[test]
fn tuya_v33_frame_roundtrip_and_crc_tamper() {
    let key = b"0123456789abcdef";
    let payload = br#"{"dps":{"20":true,"21":"colour"}}"#;
    let enc = encode_v33(7, CMD_CONTROL, payload, key, true).unwrap();

    // Simulate device reply (adds 4-byte retcode=0 before payload in 55AA reply frames)
    let mut reply = Vec::new();
    let ct = aes128_ecb_encrypt(key, payload).unwrap();
    let len = (4 + 15 + ct.len() + 8) as u32;
    reply.extend_from_slice(&PREFIX_55AA.to_be_bytes());
    reply.extend_from_slice(&7u32.to_be_bytes());
    reply.extend_from_slice(&CMD_CONTROL.to_be_bytes());
    reply.extend_from_slice(&len.to_be_bytes());
    reply.extend_from_slice(&0u32.to_be_bytes());
    reply.extend_from_slice(b"3.3\0\0\0\0\0\0\0\0\0\0\0\0");
    reply.extend_from_slice(&ct);
    let crc = crc32fast::hash(&reply);
    reply.extend_from_slice(&crc.to_be_bytes());
    reply.extend_from_slice(&SUFFIX_AA55.to_be_bytes());

    let mut tampered = reply.clone();
    tampered[25] ^= 0xFF;
    assert!(decode_next_frame(&mut tampered, TuyaVersion::V33, key).is_err());

    let frame = decode_next_frame(&mut reply, TuyaVersion::V33, key)
        .unwrap()
        .expect("complete v3.3 frame");
    assert_eq!(frame.seqno, 7);
    assert_eq!(frame.cmd, CMD_CONTROL);
    assert_eq!(frame.payload, payload);
    assert_eq!(reply, [] as [u8; 0]);
    assert_ne!(enc, [] as [u8; 0]);
}

#[test]
fn tuya_v34_session_key_and_hmac() {
    let local_key = b"fedcba9876543210";
    let local_nonce = [0x11u8; 16];
    let remote_nonce = [0x22u8; 16];
    let sess =
        derive_session_key(TuyaVersion::V34, &local_nonce, &remote_nonce, local_key).unwrap();
    assert_ne!(sess, *local_key);

    let frame = encode_v34(42, CMD_DP_QUERY, br#"{"dps":{}}"#, &sess, true).unwrap();
    assert_eq!(&frame[..4], &PREFIX_55AA.to_be_bytes());
    assert_eq!(&frame[frame.len() - 4..], &SUFFIX_AA55.to_be_bytes());
}

#[test]
fn tuya_v35_gcm_roundtrip_and_auth() {
    let local_key = b"abcdef0123456789";
    let local_nonce = [0x33u8; 16];
    let remote_nonce = [0x44u8; 16];
    let sess =
        derive_session_key(TuyaVersion::V35, &local_nonce, &remote_nonce, local_key).unwrap();
    let iv = [0x55u8; 12];

    let mut plain_with_rc = vec![0u8, 0, 0, 0];
    plain_with_rc.extend_from_slice(br#"{"dps":{"20":true}}"#);
    let mut frame = encode_v35(9, CMD_CONTROL, &plain_with_rc, &sess, &iv, false).unwrap();

    let mut tampered = frame.clone();
    tampered[22] ^= 0x01;
    assert!(decode_next_frame(&mut tampered, TuyaVersion::V35, &sess).is_err());

    let decoded = decode_next_frame(&mut frame, TuyaVersion::V35, &sess)
        .unwrap()
        .expect("complete v3.5 frame");
    assert_eq!(decoded.seqno, 9);
    assert_eq!(decoded.retcode, 0);
    assert_eq!(decoded.payload, br#"{"dps":{"20":true}}"#);
}

#[test]
fn tuya_udp_beacon_decrypts() {
    let udp_key = md5::compute(b"yGAdlopoPVldABfn").0;
    let json = br#"{"ip":"192.168.1.210","gwId":"eb12345","version":"3.3","productKey":"abc"}"#;
    let ct = aes128_ecb_encrypt(&udp_key, json).unwrap();

    let mut pkt = Vec::new();
    let len = (4 + ct.len() + 8) as u32;
    pkt.extend_from_slice(&PREFIX_55AA.to_be_bytes());
    pkt.extend_from_slice(&0u32.to_be_bytes());
    pkt.extend_from_slice(&0u32.to_be_bytes());
    pkt.extend_from_slice(&len.to_be_bytes());
    pkt.extend_from_slice(&0u32.to_be_bytes());
    pkt.extend_from_slice(&ct);
    let crc = crc32fast::hash(&pkt);
    pkt.extend_from_slice(&crc.to_be_bytes());
    pkt.extend_from_slice(&SUFFIX_AA55.to_be_bytes());

    let dev = parse_udp_beacon(&pkt).expect("valid beacon");
    assert_eq!(dev.id, "eb12345");
    assert_eq!(dev.ip, "192.168.1.210");
    assert_eq!(dev.version, "3.3");
}

#[test]
fn dp_encoding_formats() {
    assert_eq!(encode_dp24(Hsv::new(180.0, 1.0, 1.0)), "00b403e803e8");
    assert_eq!(
        encode_dp28(Hsv::new(240.0, 0.5, 0.8), true),
        "100f001f4032000000000"
    );
    assert_eq!(
        encode_dp28(Hsv::new(0.0, 1.0, 1.0), false),
        "0000003e803e800000000"
    );
}

#[test]
fn movie_extractor_ignores_letterbox_and_preserves_vibrance() {
    let w = 48u32;
    let h = 27u32;
    let mut pixels = vec![0u8; (w * h * 3) as usize];
    // Top 5 & bottom 5 rows stay pure black (letterbox bars); middle rows are vivid cyan
    for y in 5..(h - 5) {
        for x in 0..w {
            let off = ((y * w + x) * 3) as usize;
            pixels[off] = 10;
            pixels[off + 1] = 210;
            pixels[off + 2] = 250;
        }
    }
    let grid = RgbGrid {
        width: w,
        height: h,
        pixels,
    };
    let hsv = extract_movie_hsv(&grid, SampleRegion::Full, 1.25, 0.08, 1.0);
    assert!(
        hue_delta_deg(hsv.h, 190.0) < 5.0,
        "expected cyan hue ~190°, got {}",
        hsv.h
    );
    assert!(hsv.s > 0.9);
    assert!(hsv.v > 0.65);

    // Pure black fade stays at min_brightness floor
    let black = RgbGrid {
        width: w,
        height: h,
        pixels: vec![0u8; (w * h * 3) as usize],
    };
    let black_hsv = extract_movie_hsv(&black, SampleRegion::Full, 1.25, 0.10, 1.0);
    assert!((black_hsv.v - 0.10).abs() < 0.01);
}

#[test]
fn polar_smoother_wraps_red_seam_cleanly() {
    let mut sm = ColorSmoother::new(0.5);
    let _ = sm.update(Hsv::new(355.0, 1.0, 1.0));
    let mid = sm.update(Hsv::new(5.0, 1.0, 1.0));
    // Must stay near 0°/360° red, never wrap through 180° cyan
    assert!(
        hue_delta_deg(mid.h, 0.0) <= 6.0,
        "unexpected hue wrap across red seam: {}",
        mid.h
    );
}

#[test]
fn color_spec_parser_handles_all_formats() {
    assert_eq!(parse_color_spec("cyan").unwrap(), (0, 220, 255));
    assert_eq!(parse_color_spec("#ff6600").unwrap(), (255, 102, 0));
    assert_eq!(parse_color_spec("12, 34, 56").unwrap(), (12, 34, 56));
    assert!(parse_color_spec("notacolor").is_err());
}

#[test]
fn fft_music_analyzer_reacts_to_bass_hit() {
    let mut analyzer = MusicAnalyzer::new();
    let silence = vec![0.0f32; FFT_SIZE];
    let calm = analyzer.process_frame(&silence, 0.064, 1.0, 1.0);

    // Synthesize a strong 80 Hz bass pulse
    let bass_wave: Vec<f32> = (0..FFT_SIZE)
        .map(|i| 0.85 * (2.0 * PI * 80.0 * i as f32 / SAMPLE_RATE).sin())
        .collect();
    let hit = analyzer.process_frame(&bass_wave, 0.064, 1.2, 1.0);
    assert!(
        hit.v > calm.v + 0.2,
        "expected bass pulse brightness ({}) > calm ({})",
        hit.v,
        calm.v
    );
}

#[test]
fn ppm_parser_reads_p6_with_comments() {
    let mut raw = b"P6\n# generated by grim\n2 1\n255\n".to_vec();
    raw.extend_from_slice(&[255, 0, 0, 0, 255, 0]);
    let grid = parse_ppm(&raw).unwrap();
    assert_eq!(grid.width, 2);
    assert_eq!(grid.height, 1);
    assert_eq!(grid.pixels, vec![255, 0, 0, 0, 255, 0]);
}
