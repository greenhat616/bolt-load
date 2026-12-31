//! Check all tc2231 scenarios through the strict and download APIs.

use std::collections::HashSet;

use bolt_load_http::header::{
    ContentDisposition as Cd, DecodeError, DispositionParam as Param, DispositionType as Kind,
    ExtendedValue, download_filename_with,
};
use bolt_load_tests::adapter::tc2231::{
    CASES,
    Expected::{BadUtf8, Invalid, Opaque, Recover, Segments},
};
use http::HeaderValue;
use pretty_assertions::assert_eq;

// A cached wire value can round-trip even when parsing lost or reordered
// parameters. Compare the full structure for representative nameless fields.
fn check_structure(id: &str, field: &Cd) {
    let (kind, parameters) = match id {
        "attonlyucase" => (Kind::Attachment, vec![]),
        "dispext" => (Kind::Ext("x-download".into()), vec![]),
        "attcdate" => (
            Kind::Attachment,
            vec![Param::plain(
                "creation-date",
                "Tue, 14 Jan 2020 00:00:00 GMT",
            )],
        ),
        "attfncontord" => (
            Kind::Attachment,
            vec![
                Param::plain("filename*1", "y"),
                Param::plain("filename*0", "x"),
            ],
        ),
        "attfncontenc" => (
            Kind::Attachment,
            vec![
                Param::extended("filename*0*", ExtendedValue::utf8("#", None).unwrap()),
                Param::plain("filename*1", "x"),
            ],
        ),
        _ => return,
    };
    assert_eq!(field.disposition(), &kind, "{id}");
    assert_eq!(field.parameters(), parameters.as_slice(), "{id}");
}

#[test]
fn strict_and_download_by_id() {
    let mut seen = HashSet::new();
    for (id, bytes, expected) in CASES {
        assert!(seen.insert(id), "duplicate scenario {id}");
        let parsed = Cd::parse_bytes(bytes);
        let wire = HeaderValue::from_bytes(bytes).unwrap();
        assert_eq!(Cd::try_from(&wire), parsed, "{id}");
        if let Ok(text) = str::from_utf8(bytes) {
            assert_eq!(text.parse::<Cd>(), parsed, "{id}");
        }
        let selected = download_filename_with(bytes, |_, _| panic!("unexpected decoder for {id}"));
        let name = expected.suggested();
        assert_eq!(selected.as_deref(), name, "{id}");
        if matches!(expected, Invalid | Recover(_)) {
            assert!(parsed.is_err(), "{id}: {parsed:?}");
            continue;
        }
        let field = parsed.unwrap_or_else(|e| panic!("{id}: {e}"));
        check_structure(id, &field);
        assert_eq!(field.as_ref(), &wire, "{id}");
        if matches!(expected, Segments) {
            assert_eq!(field.parameters().len(), 2, "{id}");
            assert!(
                field.filename_bytes().is_none() && field.filename_ext().is_none(),
                "{id}"
            );
        }
        let strict = match expected {
            Opaque => Err(DecodeError::UndeclaredCharset),
            BadUtf8 => Err(DecodeError::InvalidBytes),
            _ => Ok(name.map(str::to_owned)),
        };
        assert_eq!(field.preferred_filename(), strict, "{id}");
    }
}
