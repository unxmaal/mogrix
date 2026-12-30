use mogrix_apphost::manifest::{Manifest, ManifestError, Opens};
use serde_json::{json, Value};

const REQUIRED: [&str; 10] = [
    "schema",
    "id",
    "name",
    "version",
    "build",
    "abi",
    "arch",
    "exec",
    "payload_size",
    "payload_sha256",
];

fn sha() -> String {
    format!("0a1b2c3d{}", "e".repeat(56))
}

fn good() -> Value {
    json!({
        "schema": 1,
        "id": "lbreakouthd",
        "name": "LBreakoutHD",
        "version": "1.2.4",
        "build": "0a1b2c3d",
        "abi": 1,
        "arch": "x86_64",
        "exec": "bin/lbreakouthd",
        "payload_size": 123,
        "payload_sha256": sha(),
    })
}

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

fn refused(v: &Value) -> ManifestError {
    Manifest::parse(&bytes(v)).expect_err("manifest should be refused")
}

fn with(key: &str, value: Value) -> Value {
    let mut v = good();
    v[key] = value;
    v
}

#[test]
fn good_manifest_parses() {
    let m = Manifest::parse(&bytes(&good())).expect("good manifest should parse");
    assert_eq!(m.schema, 1);
    assert_eq!(m.id, "lbreakouthd");
    assert_eq!(m.name, "LBreakoutHD");
    assert_eq!(m.version, "1.2.4");
    assert_eq!(m.build, "0a1b2c3d");
    assert_eq!(m.abi, 1);
    assert_eq!(m.arch, "x86_64");
    assert_eq!(m.exec, "bin/lbreakouthd");
    assert_eq!(m.payload_size, 123);
    assert_eq!(m.payload_sha256, sha());
}

#[test]
fn each_missing_field_is_refused() {
    for field in REQUIRED {
        let mut v = good();
        v.as_object_mut().unwrap().remove(field);
        assert_eq!(
            refused(&v),
            ManifestError::MissingField(field),
            "removing {field}"
        );
    }
}

#[test]
fn unknown_field_is_refused() {
    let mut v = good();
    v["extra"] = json!(1);
    assert_eq!(
        refused(&v),
        ManifestError::UnknownField("extra".to_string())
    );
}

#[test]
fn wrong_schema_is_refused() {
    assert_eq!(
        refused(&with("schema", json!(2))),
        ManifestError::WrongSchema(2)
    );
}

#[test]
fn bad_id_is_refused() {
    // 32 characters is the longest accepted id.
    let ok = Manifest::parse(&bytes(&with("id", json!("a".repeat(32)))));
    assert!(ok.is_ok(), "32-character id should be accepted");

    for id in ["", "LBreak", &"a".repeat(33), "lb/reakout", "-lbreak"] {
        assert_eq!(
            refused(&with("id", json!(id))),
            ManifestError::BadId,
            "id {id:?}"
        );
    }
}

#[test]
fn reserved_id_is_refused() {
    for id in ["state", "y2player"] {
        assert_eq!(
            refused(&with("id", json!(id))),
            ManifestError::ReservedId,
            "id {id:?}"
        );
    }
}

#[test]
fn bad_name_is_refused() {
    // Names count characters: 32 two-byte characters are 64 bytes and still accepted.
    let accented = "é".repeat(32);
    assert_eq!(accented.len(), 64);
    let ok = Manifest::parse(&bytes(&with("name", json!(accented))));
    assert!(ok.is_ok(), "32-character name should be accepted");

    for name in ["", &"a".repeat(33), "ab\u{7}c", "ab\ncd"] {
        assert_eq!(
            refused(&with("name", json!(name))),
            ManifestError::BadName,
            "name {name:?}"
        );
    }
}

#[test]
fn bad_version_is_refused() {
    let ok = Manifest::parse(&bytes(&with("version", json!("1".repeat(32)))));
    assert!(ok.is_ok(), "32-character version should be accepted");
    let ok = Manifest::parse(&bytes(&with("version", json!("1.2.4+build-7"))));
    assert!(ok.is_ok(), "1.2.4+build-7 should be accepted");

    for version in ["", &"1".repeat(33), "1.2/3", "1 2"] {
        assert_eq!(
            refused(&with("version", json!(version))),
            ManifestError::BadVersion,
            "version {version:?}"
        );
    }
}

#[test]
fn bad_exec_is_refused() {
    // The last few name a file, but not in the one way that is compared.
    for exec in [
        "",
        "/bin/lbreakouthd",
        "bin/../lbreakouthd",
        "../x",
        "./bin/x",
        "bin/./x",
        "bin//x",
        "bin/x/",
        ".",
    ] {
        assert_eq!(
            refused(&with("exec", json!(exec))),
            ManifestError::BadExec,
            "exec {exec:?}"
        );
    }
}

#[test]
fn wrong_arch_is_refused() {
    assert_eq!(
        refused(&with("arch", json!("armv7hf"))),
        ManifestError::WrongArch
    );
}

#[test]
fn wrong_abi_is_refused() {
    assert_eq!(refused(&with("abi", json!(2))), ManifestError::WrongAbi(2));
}

#[test]
fn build_must_match_the_hash() {
    assert_eq!(
        refused(&with("build", json!("0a1b2c3e"))),
        ManifestError::BuildMismatch
    );
}

#[test]
fn more_than_8128_bytes_is_refused() {
    let base = bytes(&good());
    assert!(base.len() < 8128);

    let mut at_limit = base.clone();
    at_limit.resize(8128, b'\n');
    assert!(
        Manifest::parse(&at_limit).is_ok(),
        "8128 bytes should be accepted"
    );

    let mut over = base;
    over.resize(8129, b'\n');
    assert_eq!(
        Manifest::parse(&over).unwrap_err(),
        ManifestError::TooLarge,
        "8129 bytes should be refused"
    );
}

#[test]
fn trailing_newlines_are_allowed() {
    let mut b = bytes(&good());
    b.extend_from_slice(b"\n\n\n");
    assert!(Manifest::parse(&b).is_ok());
}

#[test]
fn bad_sha256_is_refused() {
    let hex_tail = "e".repeat(56);
    let cases = [
        // 63 and 65 characters.
        (format!("0a1b2c3d{}", "e".repeat(55)), "0a1b2c3d"),
        (format!("0a1b2c3d{}", "e".repeat(57)), "0a1b2c3d"),
        // Upper case: the build matches, so only the hex check can refuse it.
        (format!("0A1B2C3D{hex_tail}"), "0a1b2c3d"),
        // A path: `build` becomes a folder name, so it must not escape.
        (format!("../../..{}", "a".repeat(56)), "../../.."),
    ];
    for (sha, build) in cases {
        let mut v = good();
        v["payload_sha256"] = json!(sha);
        v["build"] = json!(build);
        assert_eq!(refused(&v), ManifestError::BadSha256, "sha {sha:?}");
    }
}

#[test]
fn wrong_type_is_refused() {
    for field in REQUIRED {
        let wrong = match field {
            "schema" | "abi" | "payload_size" => json!("1"),
            _ => json!(1),
        };
        assert_eq!(
            refused(&with(field, wrong)),
            ManifestError::WrongType(field),
            "field {field}"
        );
    }
}

#[test]
fn not_json_is_refused() {
    let whole = bytes(&good());
    assert_eq!(
        Manifest::parse(b"").unwrap_err(),
        ManifestError::NotJson,
        "empty"
    );
    assert_eq!(
        Manifest::parse(&whole[..whole.len() / 2]).unwrap_err(),
        ManifestError::NotJson,
        "cut short"
    );
    assert_eq!(
        Manifest::parse(b"[1, 2]").unwrap_err(),
        ManifestError::NotObject,
        "an array is JSON but not an object"
    );
}

#[test]
fn sound_is_optional() {
    let m = Manifest::parse(&bytes(&good())).expect("no sound key");
    assert!(!m.sound);
    let m = Manifest::parse(&bytes(&with("sound", json!(true)))).expect("sound: true");
    assert!(m.sound);
}

#[test]
fn sound_must_be_true() {
    for value in [json!(false), json!(1), json!("true"), json!(null)] {
        assert_eq!(
            refused(&with("sound", value.clone())),
            ManifestError::WrongType("sound"),
            "sound {value}"
        );
    }

    // A `Value` cannot hold a key twice, so these are written by hand.
    let whole = String::from_utf8(bytes(&good())).unwrap();
    for twice in [
        r#""sound":true,"sound":true"#,
        r#""sound":false,"sound":true"#,
        r#""sound":null,"sound":true"#,
        r#""sound":true,"s\u006fund":true"#,
    ] {
        let text = format!("{{{twice},{}", &whole[1..]);
        assert_eq!(
            Manifest::parse(text.as_bytes()).expect_err(twice),
            ManifestError::RepeatedField("sound"),
            "{twice}"
        );
    }
    let message = ManifestError::RepeatedField("sound").to_string();
    assert_eq!(message, "the app's manifest has sound twice");
}

#[test]
fn key_file_is_optional() {
    let m = Manifest::parse(&bytes(&good())).expect("no key_file");
    assert_eq!(m.key_file, None);
    let m = Manifest::parse(&bytes(&with("key_file", json!("api-key")))).expect("a key_file");
    assert_eq!(m.key_file.as_deref(), Some("api-key"));

    // Test bundles can name one too.
    #[cfg(feature = "testkit")]
    {
        use mogrix_apphost::bundle::Bundle;
        use mogrix_apphost::testkit::{Builder, TestKey};

        let key = TestKey::new().unwrap();
        let path = std::env::temp_dir().join(format!("key-file-{}.run", std::process::id()));
        Builder::new()
            .key_file("api_key")
            .write(&key, &path)
            .unwrap();
        let bundle = Bundle::open(&path, key.public());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            bundle.unwrap().manifest().key_file.as_deref(),
            Some("api_key")
        );
    }
}

#[test]
fn key_file_must_be_a_plain_name() {
    for name in ["a", "7", "0_-", &"a".repeat(64)] {
        let m = Manifest::parse(&bytes(&with("key_file", json!(name)))).expect(name);
        assert_eq!(m.key_file.as_deref(), Some(name));
    }
    for name in [
        "",
        &"a".repeat(65),
        "_key",
        "-key",
        ".key",
        "Key",
        "aKey",
        "app.log",
        "a/b",
        "..",
        "a b",
        "key\n",
        "a\u{0}",
        "é",
    ] {
        assert_eq!(
            refused(&with("key_file", json!(name))),
            ManifestError::BadKeyFile,
            "key_file {name:?}"
        );
    }
    for value in [json!(null), json!(true), json!(1), json!(["key"])] {
        assert_eq!(
            refused(&with("key_file", value.clone())),
            ManifestError::WrongType("key_file"),
            "key_file {value}"
        );
    }
    assert_eq!(
        ManifestError::BadKeyFile.to_string(),
        "the app's key file name is not valid"
    );
}

#[test]
fn key_file_is_given_once() {
    // A `Value` cannot hold a key twice, so these are written by hand.
    let whole = String::from_utf8(bytes(&good())).unwrap();
    for twice in [
        r#""key_file":"a","key_file":"a""#,
        r#""key_file":"a","key_file":"b""#,
        r#""key_file":null,"key_file":"a""#,
        r#""key_file":"a","key\u005ffile":"a""#,
    ] {
        let text = format!("{{{twice},{}", &whole[1..]);
        assert_eq!(
            Manifest::parse(text.as_bytes()).expect_err(twice),
            ManifestError::RepeatedField("key_file"),
            "{twice}"
        );
    }
}

fn opens(folder: &str, types: &[&str]) -> Opens {
    Opens {
        folder: folder.to_owned(),
        types: types.iter().map(|&t| t.to_owned()).collect(),
    }
}

#[test]
fn opens_is_optional() {
    let m = Manifest::parse(&bytes(&good())).expect("no opens");
    assert_eq!(m.opens, None);
    let value = json!({"folder": "Books", "types": ["epub", "txt"]});
    let m = Manifest::parse(&bytes(&with("opens", value))).expect("an opens");
    assert_eq!(m.opens, Some(opens("Books", &["epub", "txt"])));

    // Test bundles can have one too.
    #[cfg(feature = "testkit")]
    {
        use mogrix_apphost::bundle::Bundle;
        use mogrix_apphost::testkit::{Builder, TestKey};

        let key = TestKey::new().unwrap();
        let path = std::env::temp_dir().join(format!("opens-{}.run", std::process::id()));
        Builder::new()
            .opens("Books", &["epub"])
            .write(&key, &path)
            .unwrap();
        let bundle = Bundle::open(&path, key.public());
        std::fs::remove_file(&path).unwrap();
        assert_eq!(
            bundle.unwrap().manifest().opens,
            Some(opens("Books", &["epub"]))
        );
    }
}

#[test]
fn opens_has_a_plain_folder() {
    let with_folder = |folder: Value| with("opens", json!({"folder": folder, "types": ["a"]}));
    for folder in ["B", "My \u{e9} books.d", &"\u{e9}".repeat(64)] {
        let m = Manifest::parse(&bytes(&with_folder(json!(folder)))).expect(folder);
        assert_eq!(m.opens, Some(opens(folder, &["a"])));
    }
    for folder in [
        "",
        &"b".repeat(65),
        "a/b",
        "/",
        ".",
        "..",
        ".books",
        " a",
        "a ",
        "a\nb",
        "a\u{0}",
        "a\u{7f}",
        "a\u{85}",
    ] {
        assert_eq!(
            refused(&with_folder(json!(folder))),
            ManifestError::BadOpensFolder,
            "folder {folder:?}"
        );
    }
    for folder in [json!(null), json!(1), json!(["Books"])] {
        assert_eq!(
            refused(&with_folder(folder)),
            ManifestError::WrongType("opens.folder")
        );
    }
    assert_eq!(
        ManifestError::BadOpensFolder.to_string(),
        "the app's document folder is not valid"
    );
}

#[test]
fn opens_has_1_to_16_plain_types() {
    let with_types = |types: Value| with("opens", json!({"folder": "Books", "types": types}));
    let many: Vec<String> = (0..17).map(|n| format!("t{n}")).collect();
    for types in [json!(["7z", "xxxxxxxx"]), json!(many[..16])] {
        let m = Manifest::parse(&bytes(&with_types(types.clone()))).expect("good types");
        assert_eq!(json!(m.opens.unwrap().types), types);
    }
    for types in [
        json!([]),
        json!(many),
        json!(["a", "b", "a"]),
        json!([""]),
        json!(["xxxxxxxxx"]),
        json!(["Epub"]),
        json!([".epub"]),
        json!(["a b"]),
        json!(["a\n"]),
        json!(["\u{e9}"]),
    ] {
        assert_eq!(
            refused(&with_types(types.clone())),
            ManifestError::BadOpensTypes,
            "types {types}"
        );
    }
    for types in [json!(null), json!("epub"), json!([1]), json!(["a", null])] {
        assert_eq!(
            refused(&with_types(types.clone())),
            ManifestError::WrongType("opens.types"),
            "types {types}"
        );
    }
    assert_eq!(
        ManifestError::BadOpensTypes.to_string(),
        "the app's document types are not valid"
    );
}

#[test]
fn opens_has_these_two_fields() {
    for value in [
        json!(null),
        json!(true),
        json!("Books"),
        json!(["B", ["a"]]),
    ] {
        assert_eq!(
            refused(&with("opens", value.clone())),
            ManifestError::WrongType("opens"),
            "opens {value}"
        );
    }
    for (value, error) in [
        (
            json!({"folder": "B"}),
            ManifestError::MissingField("opens.types"),
        ),
        (
            json!({"types": ["a"]}),
            ManifestError::MissingField("opens.folder"),
        ),
        (
            json!({"folder": "B", "types": ["a"], "more": 1}),
            ManifestError::UnknownField("opens.more".to_owned()),
        ),
    ] {
        assert_eq!(refused(&with("opens", value)), error);
    }
}

#[test]
fn opens_and_its_fields_are_given_once() {
    // Written by hand, as in `key_file_is_given_once`.
    let whole = String::from_utf8(bytes(&good())).unwrap();
    let one = r#""opens":{"folder":"B","types":["a"]}"#;
    for (twice, field) in [
        (format!("{one},{one}"), "opens"),
        (format!(r#""opens":null,{one}"#), "opens"),
        (
            r#""opens":{"folder":"A","types":["a"],"folder":"B"}"#.to_owned(),
            "opens.folder",
        ),
        (
            r#""opens":{"types":1,"folder":"B","types":["a"]}"#.to_owned(),
            "opens.types",
        ),
    ] {
        let text = format!("{{{twice},{}", &whole[1..]);
        assert_eq!(
            Manifest::parse(text.as_bytes()).expect_err(&twice),
            ManifestError::RepeatedField(field),
            "{twice}"
        );
    }
}

#[test]
fn a_document_is_accepted_by_its_name() {
    let opens = opens("Books", &["epub", "txt"]);
    let longest = format!("{}.txt", "a".repeat(251));
    for name in [
        "a.epub",
        "A Book.EPUB",
        "a.tar.Txt",
        "\u{e9} \\ $x.txt",
        &longest,
    ] {
        assert!(opens.accepts(name), "{name:?}");
    }
    for name in [
        "",
        ".",
        "..",
        "epub",
        "aepub",
        "a.pdf",
        "a.epub.zip",
        "a.epub ",
        "a.epub.",
        "a/b.epub",
        "../b.epub",
        "a\n.epub",
        "a\u{0}.epub",
        "a\u{85}.epub",
        &format!("a{longest}"),
        // The Kelvin sign, which is a k in lower case.
        "a.\u{212a}",
    ] {
        assert!(!opens.accepts(name), "{name:?}");
    }
}

#[test]
fn reads_is_optional() {
    let m = Manifest::parse(&bytes(&good())).expect("no reads");
    assert!(!m.reads);
    let m = Manifest::parse(&bytes(&with("reads", json!("sd")))).expect("a reads");
    assert!(m.reads);

    #[cfg(feature = "testkit")]
    {
        use mogrix_apphost::bundle::Bundle;
        use mogrix_apphost::testkit::{Builder, TestKey};

        let key = TestKey::new().unwrap();
        let path = std::env::temp_dir().join(format!("reads-{}.run", std::process::id()));
        Builder::new().reads().write(&key, &path).unwrap();
        let bundle = Bundle::open(&path, key.public());
        std::fs::remove_file(&path).unwrap();
        assert!(bundle.unwrap().manifest().reads);
    }
}

#[test]
fn reads_is_sd_and_nothing_else() {
    for value in ["", "SD", "sd ", "internal", "sd,internal", "/media/sd"] {
        assert_eq!(
            refused(&with("reads", json!(value))),
            ManifestError::BadReads,
            "reads {value:?}"
        );
    }
    for value in [json!(null), json!(true), json!(["sd"]), json!({"sd": true})] {
        assert_eq!(
            refused(&with("reads", value.clone())),
            ManifestError::WrongType("reads"),
            "reads {value}"
        );
    }
    assert_eq!(
        ManifestError::BadReads.to_string(),
        "what the app wants to read is not valid"
    );
}

#[test]
fn reads_is_given_once() {
    // Written by hand, as in `key_file_is_given_once`.
    let whole = String::from_utf8(bytes(&good())).unwrap();
    for first in [r#""sd""#, "null"] {
        let twice = whole.replacen('{', &format!(r#"{{"reads":{first},"reads":"sd","#), 1);
        assert_eq!(
            Manifest::parse(twice.as_bytes()),
            Err(ManifestError::RepeatedField("reads"))
        );
    }
}

#[test]
fn near_names_one_radio_or_both() {
    let near = |fields: &Value| {
        let near = Manifest::parse(&bytes(fields)).unwrap().near;
        (near.wifi, near.bluetooth, near.any())
    };
    assert_eq!(near(&good()), (false, false, false));
    for (value, expected) in [
        (json!(["wifi"]), (true, false, true)),
        (json!(["bluetooth"]), (false, true, true)),
        (json!(["wifi", "bluetooth"]), (true, true, true)),
        (json!(["bluetooth", "wifi"]), (true, true, true)),
    ] {
        assert_eq!(near(&with("near", value.clone())), expected, "near {value}");
    }
}

#[test]
fn near_is_these_names_and_nothing_else() {
    for value in [
        json!([]),
        json!([""]),
        json!(["WiFi"]),
        json!(["wifi", "nfc"]),
        json!(["wifi", "wifi"]),
        json!(["wifi", "bluetooth", "wifi"]),
    ] {
        let error = refused(&with("near", value.clone()));
        assert_eq!(error, ManifestError::BadNear, "near {value}");
    }
    for value in [
        json!(null),
        json!(true),
        json!("wifi"),
        json!(["wifi", 1]),
        json!({"wifi": true}),
    ] {
        let error = refused(&with("near", value.clone()));
        assert_eq!(error, ManifestError::WrongType("near"), "near {value}");
    }
    assert_eq!(
        ManifestError::BadNear.to_string(),
        "what the app wants to find nearby is not valid"
    );
}

#[test]
fn near_is_given_once() {
    let whole = String::from_utf8(bytes(&good())).unwrap();
    for first in [r#"["wifi"]"#, "null"] {
        let twice = whole.replacen('{', &format!(r#"{{"near":{first},"near":["wifi"],"#), 1);
        assert_eq!(
            Manifest::parse(twice.as_bytes()),
            Err(ManifestError::RepeatedField("near"))
        );
    }
}

/// Before there was `network`, the apps that needed it were those with a key.
#[test]
fn network_is_asked_for_or_comes_with_a_key() {
    let network = |fields: &Value| Manifest::parse(&bytes(fields)).unwrap().network;
    assert!(!network(&good()));
    assert!(!network(&with("sound", json!(true))));
    assert!(network(&with("network", json!(true))));
    assert!(network(&with("key_file", json!("a_key"))));
    for value in [json!(false), json!(null), json!("wifi"), json!(1)] {
        assert_eq!(
            refused(&with("network", value.clone())),
            ManifestError::WrongType("network"),
            "network {value}"
        );
    }
}

#[test]
fn network_is_given_once() {
    let whole = String::from_utf8(bytes(&good())).unwrap();
    let twice = whole.replacen('{', r#"{"network":null,"network":true,"#, 1);
    assert_eq!(
        Manifest::parse(twice.as_bytes()),
        Err(ManifestError::RepeatedField("network"))
    );
}

/// What the owner is told before an install.
#[test]
fn a_manifest_says_what_the_app_may_do() {
    let books = json!({"folder": "Books", "types": ["txt"]});
    let may = |fields: &[(&str, Value)]| {
        let mut all = good();
        for (name, value) in fields {
            all[*name] = value.clone();
        }
        Manifest::parse(&bytes(&all)).unwrap().may()
    };
    let (network, reads) = (("network", json!(true)), ("reads", json!("sd")));
    let opens = ("opens", books);
    let near = |what: &[&str]| ("near", json!(what));
    for (fields, expected) in [
        (vec![], ""),
        (vec![("sound", json!(true))], ""),
        (vec![network.clone()], "Can use the network."),
        (vec![("key_file", json!("a_key"))], "Can use the network."),
        (vec![reads.clone()], "Can read the SD card."),
        (
            vec![network.clone(), reads.clone()],
            "Can use the network and read the SD card.",
        ),
        (
            vec![network.clone(), reads.clone(), opens.clone()],
            "Can use the network, read the SD card and open files in Books.",
        ),
        (
            vec![near(&["wifi"])],
            "Can see Wi-Fi networks near you.",
        ),
        (
            vec![near(&["bluetooth"])],
            "Can see Bluetooth devices near you.",
        ),
        (
            vec![near(&["bluetooth", "wifi"])],
            "Can see Wi-Fi and Bluetooth devices near you.",
        ),
        (
            vec![network, reads, near(&["wifi"]), opens],
            "Can use the network, read the SD card, see Wi-Fi networks near you and open files in Books.",
        ),
    ] {
        assert_eq!(may(&fields), expected);
    }
}
