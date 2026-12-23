use super::*;

fn profile() -> Profile {
    Profile::from_yaml(profile::EXAMPLE).unwrap()
}

fn marker() -> Option<Regex> {
    profile().unknown_marker
}

fn ceiling(units: &[&str]) -> Ceiling {
    Ceiling {
        units: units.iter().map(|s| s.to_string()).collect(),
        exclude: Vec::new(),
    }
}

fn chunk(text: &str) -> Chunk {
    Chunk {
        path: "notes/x.md".into(),
        section: "What".into(),
        level: Some("sheet".into()),
        text: text.into(),
        metadata: Some(json!({"id": "x"})),
        note_updated: NaiveDate::from_ymd_opt(2026, 10, 30),
        relevance: 0.0312345,
    }
}

#[test]
fn empty_or_long_question_is_rejected() {
    let p = profile();
    let reason = |q: &str| validate(&p, "docs", q, 5, None).unwrap_err();
    assert_eq!(reason("   "), InvalidQuery::EmptyQuestion);
    assert_eq!(
        reason(&"x".repeat(MAX_QUESTION + 1)),
        InvalidQuery::LongQuestion
    );
    assert!(validate(&p, "docs", &"ñ".repeat(MAX_QUESTION), 5, None).is_ok());
}

#[test]
fn question_is_normalized_like_python_split() {
    let p = profile();
    let clean = |q: &str| validate(&p, "docs", q, 5, None).unwrap().1;
    assert_eq!(clean("  price \t of\n plan "), "price of plan");
    assert_eq!(clean("a\u{1f}b"), "a b");
}

#[test]
fn limit_is_clamped() {
    let p = profile();
    let limit = |n: i64| validate(&p, "docs", "x", n, None).unwrap().2;
    assert_eq!((limit(99), limit(0), limit(-3)), (MAX_CHUNKS, 1, 1));
}

#[test]
fn marked_section_is_all_unknown() {
    let (status, marked) = classify(marker().as_ref(), "TODO", "- How many.\n- Who signs.");
    assert_eq!(status, "unknown");
    assert_eq!(marked, ["- How many.", "- Who signs."]);
}

#[test]
fn marked_line_makes_the_chunk_mixed() {
    let text = "There is a gateway.\r\nThe router is UNKNOWN.";
    let (status, marked) = classify(marker().as_ref(), "State", text);
    assert_eq!(status, "mixed");
    assert_eq!(marked, ["The router is UNKNOWN."]);
}

#[test]
fn marker_inside_another_word_does_not_count() {
    assert_eq!(
        classify(marker().as_ref(), "State", "UNKNOWNS no, XUNKNOWN no"),
        ("fact", vec![])
    );
}

#[test]
fn without_a_marker_everything_is_a_fact() {
    assert_eq!(classify(None, "TODO", "UNKNOWN"), ("fact", vec![]));
}

#[test]
fn chunk_carries_source_date_and_rounded_relevance() {
    let output = format_chunk(marker().as_ref(), &chunk("Hello"));
    let expected = json!({
        "source": {"file": "notes/x.md", "section": "What"}, "updated": "2026-10-30", "authority": "sheet",
        "status": "fact", "unknown": [], "text": "Hello", "metadata": {"id": "x"}, "relevance": 0.03123,
    });
    assert_eq!(output.to_string(), expected.to_string()); // the order of the keys counts too
}

#[test]
fn text_is_cut_by_characters() {
    let long = Chunk {
        note_updated: None,
        ..chunk(&"é".repeat(MAX_TEXT + 10))
    };
    let output = format_chunk(None, &long);
    assert_eq!(output["text"].as_str().unwrap().chars().count(), MAX_TEXT);
    assert_eq!(output["updated"], Value::Null);
}

#[test]
fn call_metadata_adds_unit_and_task_id() {
    let meta = call_metadata(&profile(), "docs");
    assert_eq!(meta["agent"], "rag");
    assert_eq!(meta["unit"], "docs");
    assert!(meta["task_id"].as_str().is_some_and(|t| t.len() == 36));
}

#[test]
fn ceiling_rejects_what_is_not_its_own() {
    let p = profile();
    let c = ceiling(&["docs", "sales"]);
    for unit in ["legal", "finance"] {
        let invalid = validate(&p, unit, "x", 5, Some(&c)).unwrap_err();
        assert_eq!(invalid, InvalidQuery::OutsideCeiling);
    }
    assert_eq!(validate(&p, "sales", "x", 5, Some(&c)).unwrap().0, "sales");
    assert_eq!(validate(&p, "finance", "x", 5, None).unwrap().0, "finance");
}

#[test]
fn unknown_unit_only_shows_the_units_in_reach() {
    let p = profile();
    let invalid = validate(&p, "mars", "x", 5, Some(&ceiling(&["sales"]))).unwrap_err();
    assert_eq!(invalid.to_string(), "unknown unit; valid: sales");
    assert!(validate(&p, "mars", "x", 5, None).is_err());
}

#[test]
fn description_with_a_ceiling_only_names_its_units() {
    let p = profile();
    let c = ceiling(&["docs", "sales"]);
    for (tool, line) in [
        (search_tool(&p, Some(&c)), "\nunit: docs, sales.\n"),
        (legacy::tool(&p, Some(&c)), "\nunidad: docs, sales.\n"),
    ] {
        let description = tool.description.unwrap();
        assert!(description.starts_with(&p.description));
        assert!(description.contains(line));
        assert!(!description.contains("finance"));
    }
    let open = search_tool(&p, None).description.unwrap();
    assert!(open.contains("legal (public statutes)"));
}

#[test]
fn arguments_with_pydantic_tolerance() {
    for names in [ARGUMENTS, legacy::ARGUMENTS] {
        let [unit, question, limit] = names;
        let read = |v: Value| read_arguments(names, v.as_object());
        for (sent, expected) in [
            (json!(null), DEFAULT_CHUNKS),
            (json!(3), 3),
            (json!(3.0), 3),
            (json!("4"), 4),
        ] {
            let arguments = json!({unit: "docs", question: "p", limit: sent});
            assert_eq!(read(arguments).unwrap().2, expected);
        }
        assert_eq!(
            read(json!({unit: "docs", question: "p"})).unwrap().2,
            DEFAULT_CHUNKS
        );
        assert!(read(json!({unit: "docs", question: "p", limit: 3.5})).is_err());
        assert!(read(json!({question: "p"})).is_err());
        assert!(read(json!({unit: 1, question: "p"})).is_err());
    }
}

#[test]
fn lines_like_python_splitlines() {
    assert_eq!(lines("a\nb\r\nc\rd\u{2028}e\n"), ["a", "b", "c", "d", "e"]);
    assert_eq!(lines(""), Vec::<&str>::new());
}
