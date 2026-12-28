use super::*;
use crate::media::MediaDescriptor;

fn synthetic_state() -> AccountState {
    AccountState {
        schema: 1,
        device: crate::DeviceProfile {
            device_id: vec![1; 16],
            device_type: "UnifiedPCLinux synthetic x86_64".into(),
            client_version: -227271398,
        },
        uin: 123,
        own_username: "synthetic-user".into(),
        cookie: vec![],
        session_key: vec![1; 16],
        request_key: vec![],
        response_key: vec![],
        auto_auth_key: vec![],
        key_info: vec![],
        database_password: vec![],
        auth_snapshot: Default::default(),
        long_host: "long.weixin.qq.com".into(),
        short_host: "short.weixin.qq.com".into(),
    }
}

#[test]
fn metadata_matches_independent_synthetic_wire_vectors() {
    let state = synthetic_state();
    let descriptor = |quality, file_name: &str| UploadedMedia {
        descriptor: MediaDescriptor {
            file_id: "synthetic-file-id".into(),
            aes_key: vec![1; 16],
            quality,
            expected_bytes: Some(30),
            expected_md5: Some("0".repeat(32)),
            strict_size: true,
            expires_at: None,
        },
        plaintext_bytes: 30,
        md5: "0".repeat(32),
        sha256: "0".repeat(64),
        file_name: file_name.into(),
        width: Some(16),
        height: Some(12),
    };
    let expected: serde_json::Value =
        serde_json::from_str(include_str!("../fixtures/synthetic-media-wire.json")).unwrap();
    let file = file_send_request(
        &state,
        "filehelper",
        "synthetic_client_id_0001",
        1234567,
        &descriptor(MediaQuality::File, "example&.txt"),
    )
    .unwrap();
    let file_outer = p::decode(&file).unwrap();
    let expected_file =
        p::decode(&hex::decode(expected["fileHex"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(
        p::data(&file_outer, 1).unwrap(),
        p::data(&expected_file, 1).unwrap()
    );
    assert_eq!(
        p::data(&file_outer, 5).unwrap(),
        p::data(&expected_file, 5).unwrap()
    );
    let file_app = p::decode(p::data(&file_outer, 2).unwrap()).unwrap();
    let expected_file_app = p::decode(p::data(&expected_file, 2).unwrap()).unwrap();
    assert_eq!(
        p::data(&file_app, 12).unwrap(),
        crate::wire::DEFAULT_MSG_SOURCE.as_bytes()
    );
    for num in [1, 2, 4, 6, 8, 13, 14, 15] {
        assert_eq!(
            p::data(&file_app, num).unwrap(),
            p::data(&expected_file_app, num).unwrap()
        );
    }
    let share_xml = share_xml(
        "synthetic-user",
        "A <title> & preview",
        "https://example.invalid/a?x=1&y=2",
        Some("Description <as text>"),
        Some("https://example.invalid/preview.jpg"),
    )
    .unwrap();
    assert!(share_xml.starts_with("<appmsg "));
    assert!(share_xml.contains("<title>A &lt;title&gt; &amp; preview</title>"));
    assert!(share_xml.contains("<type>5</type>"));
    assert!(share_xml.contains("<url>https://example.invalid/a?x=1&amp;y=2</url>"));
    assert!(share_xml.ends_with("<fromusername>synthetic-user</fromusername>"));
    assert!(!share_xml.contains("<msg>"));
    let share =
        share_send_request(&state, "room@chatroom", "share-client", 1234567, &share_xml).unwrap();
    let outer = p::decode(&share).unwrap();
    let app = p::decode(p::data(&outer, 2).unwrap()).unwrap();
    assert_eq!(p::scalar(&app, 5).unwrap(), 5);
    assert_eq!(p::data(&app, 4).unwrap(), b"room@chatroom");
    assert_eq!(p::data(&app, 6).unwrap(), share_xml.as_bytes());
    assert_eq!(p::scalar(&app, 7).unwrap(), 1234567);
    assert_eq!(p::data(&app, 8).unwrap(), b"share-client");
    assert_eq!(
        p::data(&app, 12).unwrap(),
        crate::wire::DEFAULT_MSG_SOURCE.as_bytes()
    );
    assert!(p::optional_data(&outer, 5).unwrap().is_none()); // No file MD5 for a URL share.
    let src_hex = hex::encode(crate::wire::DEFAULT_MSG_SOURCE.as_bytes());
    let image = UploadedImage {
        original: Some(descriptor(MediaQuality::Original, "image.jpg")),
        standard: descriptor(MediaQuality::Standard, "image.jpg"),
        thumbnail: descriptor(MediaQuality::Thumbnail, "image.jpg"),
    };
    let expected_image_hex = expected["imageHex"].as_str().unwrap().replacen(
        "68007a11",
        &format!("68007232{src_hex}7a11"),
        1,
    );
    assert_eq!(
        hex::encode(
            image_send_request(&state, "filehelper", "synthetic_client_id_0001", &image).unwrap()
        ),
        expected_image_hex
    );
    let video = UploadedVideo {
        video: descriptor(MediaQuality::Video, "video.mp4"),
        thumbnail: descriptor(MediaQuality::Thumbnail, "thumb.jpg"),
        original: None,
    };
    let expected_video_hex = expected["videoHex"].as_str().unwrap().replacen(
        "70007a008201",
        &format!("70007a32{src_hex}8201"),
        1,
    );
    assert_eq!(
        hex::encode(
            video_send_request(&state, "filehelper", "synthetic_client_id_0001", &video, 4)
                .unwrap()
        ),
        expected_video_hex
    );
    // A note that fits one request keeps the single end-flagged request shape.
    let encoded = [vec![2], b"#!SILK_V3".to_vec(), vec![0; 6]].concat();
    let upload = VoiceUpload::new(
        "filehelper",
        "synthetic_client_id_0001",
        1234567,
        4000,
        &encoded,
    )
    .unwrap();
    assert_eq!((upload.request_count(), upload.is_final()), (1, true));
    let expected_voice_hex = expected["voiceHex"].as_str().unwrap().replacen(
        "58006804",
        &format!("58006232{src_hex}6804"),
        1,
    );
    assert_eq!(
        hex::encode(upload.request(&state).unwrap()),
        expected_voice_hex
    );
}
