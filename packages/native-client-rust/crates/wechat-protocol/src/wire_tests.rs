use super::*;

#[test]
fn auth_and_push_login_requests_use_consistent_zh_cn_locale_and_timezone() {
    let device = DeviceProfile {
        device_id: b"0123456789abcdef".to_vec(),
        device_type: "UnifiedPCLinux x86_64".into(),
        client_version: -227271398,
    };
    let mut point = vec![4u8; 57];
    point[0] = 4;
    let manual = manual_auth(&device, "linux-host", b"c3", b"c4", &point, b"").unwrap();
    let manual_outer = p::decode(&manual).unwrap();
    let manual_aes = p::decode(p::data(&manual_outer, 2).unwrap()).unwrap();
    assert_eq!(p::data(&manual_aes, 10).unwrap(), b"zh_CN");
    assert_eq!(p::data(&manual_aes, 11).unwrap(), b"8.00");

    let auto_key = p::message(&[
        p::bytes(1, &p::buffer(&[1u8; 32])),
        p::bytes(2, &p::buffer(&[2u8; 16])),
    ])
    .unwrap();
    let state = AccountState {
        schema: 1,
        device: device.clone(),
        uin: 42,
        own_username: "wxid_self".into(),
        cookie: vec![],
        session_key: vec![1; 16],
        request_key: vec![2; 24],
        response_key: vec![3; 24],
        auto_auth_key: auto_key.clone(),
        key_info: vec![],
        database_password: vec![],
        auth_snapshot: Default::default(),
        long_host: "long.weixin.qq.com".into(),
        short_host: "short.weixin.qq.com".into(),
    };
    let auto = auto_auth(&state, &point, "linux-host").unwrap();
    let auto_outer = p::decode(&auto).unwrap();
    let auto_aes = p::decode(p::data(&auto_outer, 2).unwrap()).unwrap();
    assert_eq!(p::data(&auto_aes, 11).unwrap(), b"zh_CN");
    assert_eq!(p::data(&auto_aes, 12).unwrap(), b"8.00");

    let push = push_login(&device, "wxid_self", &auto_key, &point).unwrap();
    let push_fields = p::decode(&push).unwrap();
    assert_eq!(p::data(&push_fields, 13).unwrap(), b"zh_CN");
}
