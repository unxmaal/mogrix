use mogrix_apphost::proto::{FromApp, ProtoError, ToApp};

#[test]
fn exact_bytes_of_each_message() {
    assert_eq!(
        FromApp::Hello { version: 1 }.encode(),
        [0x01, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        FromApp::Frame { buffer: 1 }.encode(),
        [0x02, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Welcome.encode(),
        [0x65, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Release { buffer: 0 }.encode(),
        [0x66, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Key { key: 2, down: true }.encode(),
        [0x67, 0x00, 0x02, 0x00, 0x01, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Key {
            key: 1,
            down: false
        }
        .encode(),
        [0x67, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Wheel { clicks: -3 }.encode(),
        [0x68, 0x00, 0x00, 0x00, 0xfd, 0xff, 0xff, 0xff]
    );
    assert_eq!(
        ToApp::Close.encode(),
        [0x69, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Visible { visible: false }.encode(),
        [0x6a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    assert_eq!(
        ToApp::Visible { visible: true }.encode(),
        [0x6a, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00]
    );
}

#[test]
fn round_trip() {
    for m in [
        FromApp::Hello { version: 1 },
        FromApp::Frame { buffer: 0 },
        FromApp::Frame { buffer: 1 },
    ] {
        assert_eq!(FromApp::decode(&m.encode()), Ok(m));
    }
    for m in [
        ToApp::Welcome,
        ToApp::Release { buffer: 1 },
        ToApp::Key {
            key: 2,
            down: false,
        },
        ToApp::Wheel { clicks: 5 },
        ToApp::Wheel { clicks: i32::MIN },
        ToApp::Close,
        ToApp::Visible { visible: true },
    ] {
        assert_eq!(ToApp::decode(&m.encode()), Ok(m));
    }
}

#[test]
fn wrong_size_is_refused() {
    for len in [0usize, 7, 9] {
        let bytes = vec![0x01u8; len];
        assert_eq!(FromApp::decode(&bytes), Err(ProtoError::WrongSize(len)));
        assert_eq!(ToApp::decode(&bytes), Err(ProtoError::WrongSize(len)));
    }
}

#[test]
fn unknown_type_is_refused() {
    let bytes = [0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(FromApp::decode(&bytes), Err(ProtoError::UnknownType(7)));
    assert_eq!(ToApp::decode(&bytes), Err(ProtoError::UnknownType(7)));
}

#[test]
fn bad_flag_is_refused() {
    // KEY (103) with b = 2, and VISIBLE (106) with b = -1 and b = 2.
    let key = [0x67, 0x00, 0x01, 0x00, 0x02, 0x00, 0x00, 0x00];
    assert_eq!(ToApp::decode(&key), Err(ProtoError::BadValue));
    let neg = [0x6a, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff];
    assert_eq!(ToApp::decode(&neg), Err(ProtoError::BadValue));
    let two = [0x6a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00];
    assert_eq!(ToApp::decode(&two), Err(ProtoError::BadValue));
}

#[test]
fn host_refuses_host_messages() {
    let welcome = ToApp::Welcome.encode();
    assert!(FromApp::decode(&welcome).is_err());
    let hello = FromApp::Hello { version: 1 }.encode();
    assert!(ToApp::decode(&hello).is_err());
}

#[test]
fn quiet_is_107() {
    let bytes = [0x6b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(ToApp::Quiet.encode(), bytes);
    assert_eq!(ToApp::decode(&bytes), Ok(ToApp::Quiet));
    assert_eq!(FromApp::decode(&bytes), Err(ProtoError::UnknownType(107)));
}
