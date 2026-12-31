//! Additional HTTP cases inspired by Actix Web (constructors and escaping),
//! Chromium (field boundaries) and Go mime (duplicates and token grammar).
//!
//! Coverage map for http-content-disposition 0.2.2. These are independent
//! examples, grouped by the upstream test names and the policy used here.
//!
//! API (22)
//! - disposition_types, whitespace_everywhere, params_and_raw_params:
//!   inspect types, ordered parameters, field bytes and quoted pairs.
//! - ext_values, precedence, get_filename_cases: exercise both orders,
//!   explicit decoding failures and the optional callback.
//! - continuations: preserve unknown keys separately (tc2231).
//! - lenient_utf8_recovery, non_latin1_text_in_quoted_strings: retain
//!   opaque bytes without guessing a charset.
//! - strict_rejects, error_positions_for_bytes, lenient_details: test
//!   byte offsets and bounded recovery through the download entry point.
//! - size: an ordinary extension, without a numeric accessor.
//! - sanitize_examples: task tests check only the final path component.
//! - sanitize_options, sanitize_rejects_bad_options, truncation: outside
//!   the task contract, which has no renaming or truncation policy.
//! - build_plain, build_non_ascii, build_params, build_rejects,
//!   round_trip_examples: validate constructors and cached HTTP output.
//!
//! Download (5)
//! - candidates, mode_is_passed_on: shared metadata fixtures cover both
//!   readers, HEAD and 206. Only the disposition supplies a name.
//! - content_type, default_must_be_safe, extension_table: no URL, MIME or
//!   default-name synthesis. Missing names fail save_into, save_to is explicit.
//!
//! Properties (7)
//! - parse_never_panics, parse_bytes_never_panics, strict_valid_is_lenient_valid:
//!   arbitrary bytes, strings and generated well-formed fields.
//! - build_round_trips, build_params_round_trip: Unicode and parameter maps.
//! - get_filename_is_safe, safe_filename_invariants: destination tests check
//!   one idempotent component and platform rules instead of a length cap.

use bolt_load_http::header::{
    BuildError, ContentDisposition as Cd, DecodeError, DispositionParam as Param,
    DispositionType as Kind, ExtendedValue, ParseError, download_filename_with,
};
use headers::{ContentDisposition as Raw, Header, HeaderMapExt};
use http::{HeaderMap, HeaderValue, header::CONTENT_DISPOSITION};
use pretty_assertions::assert_eq;
use proptest::prelude::*;

fn unexpected(_: &str, _: &[u8]) -> Result<String, DecodeError> {
    panic!("decoder should not run")
}

#[test]
fn unrecognized_labels_and_parameters_stay_available() {
    for label in ["windows-1252", "ISO-8859-15", "x-private"] {
        let field = format!("x-report; Size=001; filename*={label}''%A4");
        let cd: Cd = field.parse().unwrap();
        assert_eq!(
            cd.parameter("size").unwrap().plain_bytes(),
            Some(&b"001"[..])
        );
        assert_eq!(
            cd.preferred_filename(),
            Err(DecodeError::UnsupportedCharset)
        );
        let value = cd.filename_ext().unwrap();
        assert_eq!(value.as_bytes(), &[0xa4]);
        assert_eq!(value.charset(), label);
        assert_eq!(value.language(), None);
        assert_eq!(
            value.decode_with(|_, _| Ok("custom".into())).unwrap(),
            "custom"
        );
        assert_eq!(HeaderValue::from(cd).as_bytes(), field.as_bytes());
    }
}

#[test]
fn constructors() {
    for (cd, expected) in [
        (Cd::inline("log file"), "inline; filename=\"log file\""),
        (
            Cd::attachment("out.bin"),
            "attachment; filename=\"out.bin\"",
        ),
        (
            Cd::inline("\0\na"),
            "inline; filename=\"__a\"; filename*=UTF-8''%00%0Aa",
        ),
        (
            Cd::inline("é\x7f"),
            "inline; filename=\"__\"; filename*=UTF-8''%C3%A9%7F",
        ),
        (
            Cd::attachment("\r\n\x0b\x0c"),
            "attachment; filename=\"____\"; filename*=UTF-8''%0D%0A%0B%0C",
        ),
        (Cd::inline("1\t2"), "inline; filename=\"1\t2\""),
        (
            Cd::attachment("文.txt"),
            "attachment; filename=\"_.txt\"; filename*=UTF-8''%E6%96%87.txt",
        ),
    ] {
        assert_eq!(cd.as_ref(), expected);
        assert_eq!(Cd::try_from(HeaderValue::from(&cd)).unwrap(), cd);
    }
}

#[test]
fn form_field_escaping_and_extension_order() {
    for (value, encoded) in [
        ("id", "id"),
        ("x;y", "\"x;y\""),
        ("", "\"\""),
        ("\"a\"", "\"\\\"a\\\"\""),
        (" a", "\" a\""),
        ("a ", "\"a \""),
        ("a b", "\"a b\""),
        ("x\\y", "\"x\\\\y\""),
        ("a=b", "\"a=b\""),
    ] {
        let cd = Cd::try_from_parts(
            Kind::FormData,
            vec![
                Param::plain("Name", value),
                Param::plain("filename", "test"),
                Param::extended(
                    "Title*",
                    ExtendedValue::utf8("中", Some("zh-Hant")).unwrap(),
                ),
            ],
        )
        .unwrap();
        assert_eq!(
            cd.to_string(),
            format!("form-data; name={encoded}; filename=\"test\"; title*=UTF-8'zh-Hant'%E4%B8%AD")
        );
        assert_eq!(cd.parameters()[0].name(), "name");
        assert_eq!(
            cd.parameter("TITLE*")
                .unwrap()
                .extended_value()
                .unwrap()
                .language(),
            Some("zh-Hant")
        );
        assert_eq!(cd.to_string().parse::<Cd>().unwrap(), cd);
        let (kind, params) = cd.clone().into_parts();
        assert_eq!(Cd::try_from_parts(kind, params).unwrap(), cd);
    }
}

#[test]
fn attr_char_table() {
    let allowed = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz!#$&+-.^_\x60|~";
    for b in 0..=127 {
        let c = char::from(b);
        let encoded = ExtendedValue::utf8(&c.to_string(), None)
            .unwrap()
            .to_string();
        let raw = format!("UTF-8''{c}");
        if allowed.contains(&b) {
            assert_eq!(encoded, raw);
        } else {
            assert!(raw.parse::<ExtendedValue>().is_err());
            assert_eq!(encoded, format!("UTF-8''%{b:02X}"));
        }
        assert_eq!(encoded.parse::<ExtendedValue>().unwrap().as_bytes(), &[b]);
    }
    assert_eq!(
        ExtendedValue::utf8("a-b=c@d", None).unwrap().to_string(),
        "UTF-8''a-b%3Dc%40d"
    );
}

#[test]
fn construction_rejects_invalid_components() {
    assert!(matches!(
        Cd::try_from_parts(Kind::Ext("x;y".into()), vec![]),
        Err(BuildError::InvalidType)
    ));
    assert!(matches!(
        Cd::try_from_parts(
            Kind::Inline,
            vec![Param::plain("k", "a"), Param::plain("K", "a")]
        ),
        Err(BuildError::DuplicateParameter { index: 1 })
    ));
    for param in [
        Param::plain("", "x"),
        Param::plain("a b", "x"),
        Param::plain("k*", "x"),
        Param::plain("k", "\r\n"),
        Param::plain("k", "\0"),
        Param::plain("k", "ñ"),
        Param::extended("*", "UTF-8''x".parse().unwrap()),
        Param::extended("k", "UTF-8''x".parse().unwrap()),
        Param::extended("k*", "UTF-8''%80".parse().unwrap()),
        Param::extended("k*", "ISO-8859-1''abc".parse().unwrap()),
    ] {
        assert!(matches!(
            Cd::try_from_parts(Kind::Inline, vec![param]),
            Err(BuildError::InvalidParameter { index: 0 })
        ));
    }
    assert!(ExtendedValue::utf8("x", Some("bad_tag")).is_err());
}

#[test]
fn header_map_distinguishes_missing_invalid_and_repeated_fields() {
    let mut map = HeaderMap::new();
    assert_eq!(Cd::name(), &CONTENT_DISPOSITION);
    assert_eq!(Raw::name(), Cd::name());
    assert!(Cd::decode(&mut std::iter::empty()).is_err());
    assert_eq!(map.typed_try_get::<Cd>().unwrap(), None);
    map.insert(CONTENT_DISPOSITION, HeaderValue::from_static("x, y"));
    assert!(map.typed_try_get::<Cd>().is_err());
    assert!(map.typed_get::<Cd>().is_none());
    map.insert(CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
    map.append(CONTENT_DISPOSITION, HeaderValue::from_static("inline"));
    assert!(map.typed_try_get::<Cd>().is_err());
    assert!(map.typed_get::<Cd>().is_none());
    let cd = Cd::attachment("x,y");
    map.typed_insert(cd.clone());
    assert_eq!(map.get_all(CONTENT_DISPOSITION).iter().count(), 1);
    assert_eq!(map.typed_get::<Cd>(), Some(cd.clone()));
    let raw = map.typed_get::<Raw>().unwrap();
    assert!(raw.is_attachment());
    map.clear();
    map.typed_insert(raw);
    assert_eq!(map.typed_try_get::<Cd>().unwrap(), Some(cd));
    map.typed_insert(Cd::inline("other"));
    assert!(map.typed_get::<Raw>().unwrap().is_inline());
}

#[test]
fn opaque_field_bytes_survive_typed_forwarding() {
    let raw = b"X-File ;\tFILENAME = \"\xff\\\x80\" ";
    let input = HeaderValue::from_bytes(raw).unwrap();
    let cd = Cd::try_from(&input).unwrap();
    assert_eq!(cd.disposition(), &Kind::Ext("X-File".to_owned()));
    assert_eq!(cd.filename_bytes(), Some(&b"\xff\x80"[..]));
    assert_eq!(
        cd.preferred_filename_with(unexpected),
        Err(DecodeError::UndeclaredCharset)
    );
    let mut output = Vec::new();
    cd.encode(&mut output);
    assert_eq!(output, vec![input.clone()]);
    assert_eq!(HeaderValue::from(cd), input);
    assert_eq!(
        " INLINE ; filename = file ".parse::<Cd>().unwrap(),
        Cd::inline("file")
    );
}

#[test]
fn syntax_and_byte_offsets() {
    for byte in (0..32).chain([127]).filter(|&b| b != b'\t') {
        let bytes = [b'x', b';', b'k', b'=', b'"', byte, b'"'];
        assert_eq!(
            Cd::parse_bytes(&bytes),
            Err(ParseError::Field { offset: 5 })
        );
        assert_eq!(download_filename_with(&bytes, unexpected), None);
    }
    for (raw, offset) in [
        ("", 0),
        ("x; k=v; K=t", 8),
        ("x;p=\"abc", 8),
        ("x;x*=UTF-8''%", 12),
        ("x;x*=UTF-8'_'abc", 11),
    ] {
        assert_eq!(raw.parse::<Cd>().unwrap_err().offset(), offset, "{raw}");
    }
}

#[test]
fn ambiguous_fields_never_choose_a_name() {
    for tail in [
        "filename=a",
        "Filename=b",
        "x=1;X=1",
        "filename*=bad;FILENAME*=UTF-8''b",
        "x={abc}",
        "bad;next=value",
        "x=\"no end",
        "x=\"end\\",
        "x=\"a\"x",
        "filename*=UTF-8''a,inline",
        "filename*=UTF-8''a filename=trap",
        "filename*=\"unclosed",
        "x=a, attachment",
        "x=",
    ] {
        let field = format!("attachment;filename=a;{tail}");
        assert!(field.parse::<Cd>().is_err(), "{tail}");
        assert_eq!(
            download_filename_with(field.as_bytes(), unexpected),
            None,
            "{tail}"
        );
    }
    let field = "inline;filename=\"{x},y;z\"";
    assert_eq!(
        field
            .parse::<Cd>()
            .unwrap()
            .preferred_filename()
            .unwrap()
            .as_deref(),
        Some("{x},y;z")
    );
}

#[test]
fn recovery_is_limited_to_downloads() {
    for bad in [
        "",
        " ; ;",
        "filename*=",
        "filename*=bad",
        "filename*=\"x;filename=trap\"",
        "filename*=UTF-8''%1",
        "filename*=UTF-8''%xy",
        "filename*=UTF-8''a=b",
        "filename*=UTF-8''two words",
        "other*=''lost",
        "other*=UTF-8'_'x",
        "filename*=UTF-8''é",
    ] {
        for field in [
            format!("inline;filename=a;{bad}"),
            format!("inline;{bad};filename=a"),
        ] {
            assert!(field.parse::<Cd>().is_err(), "{field}");
            assert_eq!(
                download_filename_with(field.as_bytes(), unexpected).as_deref(),
                Some("a"),
                "{field}"
            );
        }
    }
}

#[test]
fn private_use_language_subtags_are_checked_before_decoding() {
    for tag in ["x--", "x-abc-", "x-123456789", "X--a", "x-ø", "x-a_b"] {
        assert!(ExtendedValue::utf8("bad", Some(tag)).is_err(), "{tag}");
        for charset in ["UTF-8", "other"] {
            let value = format!("{charset}'{tag}'bad");
            assert!(value.parse::<ExtendedValue>().is_err(), "{value}");
            let field = format!("attachment;filename=base;filename*={value}");
            assert_eq!(
                field.parse::<Cd>().unwrap_err(),
                ParseError::Extended {
                    offset: field.find(tag).unwrap()
                },
                "{field}",
            );
            assert_eq!(
                download_filename_with(field.as_bytes(), unexpected).as_deref(),
                Some("base"),
                "{field}",
            );
        }
    }
    for tag in ["x-a", "x-12345678"] {
        let value = ExtendedValue::utf8("good", Some(tag)).unwrap();
        let field = format!("attachment;filename=base;filename*={value}");
        assert_eq!(field.parse::<Cd>().unwrap().filename_ext(), Some(&value));
        assert_eq!(
            download_filename_with(field.as_bytes(), unexpected).as_deref(),
            Some("good")
        );
    }
}

#[test]
fn empty_extension_still_requires_a_known_charset_for_direct_decoding() {
    let value: ExtendedValue = "Unknown''".parse().unwrap();
    assert_eq!(value.decode(), Err(DecodeError::UnsupportedCharset));
    let result = value.decode_with(|label, bytes| {
        assert_eq!(label, "Unknown");
        assert!(bytes.is_empty());
        Err(DecodeError::InvalidBytes)
    });
    assert_eq!(result, Err(DecodeError::InvalidBytes));
    let field = b"inline;filename*=Unknown''";
    assert_eq!(
        Cd::parse_bytes(field)
            .unwrap()
            .preferred_filename_with(unexpected),
        Ok(None)
    );
    assert_eq!(download_filename_with(field, unexpected), None);
}

#[test]
fn empty_custom_decoding_uses_only_a_nonempty_ascii_fallback() {
    for (suffix, expected) in [(";filename=base", Some("base")), ("", None)] {
        let field: Cd = format!("inline;filename*=custom''data{suffix}")
            .parse()
            .unwrap();
        let name = field.preferred_filename_with(|label, bytes| {
            assert_eq!(label, "custom");
            assert_eq!(bytes, b"data");
            Ok(String::new())
        });
        assert_eq!(name, Ok(expected.map(str::to_owned)));
    }
}

#[test]
fn extension_errors_take_precedence_over_an_opaque_fallback() {
    for (value, error) in [
        ("Unknown''data", DecodeError::UnsupportedCharset),
        ("UTF-8''%FF", DecodeError::InvalidBytes),
    ] {
        let mut field = b"attachment;filename=\"\xff\";filename*=".to_vec();
        field.extend_from_slice(value.as_bytes());
        assert_eq!(
            Cd::parse_bytes(&field).unwrap().preferred_filename(),
            Err(error)
        );
    }
}

#[test]
fn builtins_and_empty_values_bypass_the_callback() {
    for (parameters, expected) in [
        ("filename*=uTf-8'en'%2541+", Some("%41+")),
        ("filename*=UTF-8''abc \t;filename=x", Some("abc")),
        ("filename*=iso-8859-1''%80%FF", Some("\u{80}ÿ")),
        ("filename*=uTf-8''%e4;filename=x", Some("x")),
        ("filename=x;filename*=Unknown''", Some("x")),
        ("filename=\"\";filename*=UTF-8''", None),
        ("filename=\"\"", None),
        ("filename*=Unknown''", None),
        ("filename=z", Some("z")),
    ] {
        let cd = format!("inline;{parameters}").parse::<Cd>().unwrap();
        assert_eq!(
            cd.preferred_filename_with(unexpected).unwrap().as_deref(),
            expected
        );
    }
}

#[test]
fn extra_decoder_is_called_once_and_only_on_unknown_labels() {
    let star = "filename*=GbK'zh'%D6%D0";
    for params in [format!("{star};filename=a"), format!("filename=a;{star}")] {
        let cd = format!("attachment;{params}").parse::<Cd>().unwrap();
        let ext = cd.filename_ext().unwrap();
        assert_eq!(ext.charset(), "GbK");
        assert_eq!(ext.language(), Some("zh"));
        assert_eq!(ext.decode(), Err(DecodeError::UnsupportedCharset));
        assert_eq!(cd.preferred_filename().unwrap().as_deref(), Some("a"));
        let mut calls = 0;
        let selected = cd.preferred_filename_with(|label, bytes| {
            calls += 1;
            assert_eq!((label, bytes), ("GbK", &b"\xd6\xd0"[..]));
            Ok("中".into())
        });
        assert_eq!(calls, 1);
        assert_eq!(selected.unwrap().as_deref(), Some("中"));
        assert_eq!(
            cd.preferred_filename_with(|_, _| Err(DecodeError::InvalidBytes))
                .unwrap()
                .as_deref(),
            Some("a")
        );
    }
    let cd: Cd = "inline;filename*=GBK''%D6".parse().unwrap();
    assert_eq!(
        cd.preferred_filename(),
        Err(DecodeError::UnsupportedCharset)
    );
    assert_eq!(
        cd.preferred_filename_with(|_, _| Err(DecodeError::InvalidBytes)),
        Err(DecodeError::InvalidBytes)
    );
}

proptest! {
    #[test]
    fn arbitrary_bytes_and_text(raw in any::<Vec<u8>>(), text in any::<String>()) {
        for bytes in [&raw[..], text.as_bytes()] {
            let selected = download_filename_with(bytes, |_, _| Err(DecodeError::UnsupportedCharset));
            match Cd::parse_bytes(bytes) {
                Ok(cd) => {
                    prop_assert_eq!(cd.as_ref().as_bytes(), bytes);
                    prop_assert_eq!(cd.preferred_filename().ok().flatten(), selected);
                }
                Err(e) => prop_assert!(e.offset() <= bytes.len()),
            }
        }
    }

    #[test]
    fn unicode_round_trip(name in any::<String>()) {
        let cd = Cd::attachment(&name);
        let wire = HeaderValue::from(&cd);
        prop_assert!(!wire.as_bytes().iter().any(|b| matches!(b, b'\r' | b'\n' | 0)));
        prop_assert_eq!(Cd::try_from(wire.clone()).unwrap(), cd);
        let expected = (!name.is_empty()).then_some(name);
        prop_assert_eq!(download_filename_with(wire.as_bytes(), unexpected), expected);
    }

    #[test]
    fn parameter_round_trip(values in proptest::collection::btree_map("[a-z]{1,8}", "[ -~]{0,40}", 0..6)) {
        let params = values.into_iter().map(|(key, value)| Param::plain(&key, value)).collect();
        let cd = Cd::try_from_parts(Kind::FormData, params).unwrap();
        prop_assert_eq!(Cd::try_from(cd.as_ref()).unwrap(), cd);
    }
}
