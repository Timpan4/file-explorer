use super::*;
use crate::EntryKind;

fn preview_names(sources: &[&str], siblings: &[&str], rule: Rule) -> Vec<Row> {
    preview(
        &sources
            .iter()
            .map(|&name| Entry::new(name, EntryKind::File))
            .collect::<Vec<_>>(),
        &siblings.iter().map(OsString::from).collect(),
        &rule,
    )
}

fn plan(pairs: &[(&str, &str)]) -> Plan {
    Plan::from_preview(
        &pairs
            .iter()
            .map(|(old, new)| Row {
                old: old.into(),
                new: Some(new.into()),
                status: Status::Renamed,
            })
            .collect::<Vec<_>>(),
    )
    .unwrap()
}

fn order(plan: &Plan) -> Vec<(String, String)> {
    fn name(name: Name<'_>) -> String {
        match name {
            Name::Entry(name) => name.to_str().unwrap().into(),
            Name::Temporary(entry) => format!("temp{entry}"),
        }
    }
    plan.steps()
        .iter()
        .map(|step| (name(step.from), name(step.to)))
        .collect()
}

fn check_order(plan: &Plan, expected: &[(&str, &str)]) {
    assert_eq!(
        order(plan),
        expected
            .iter()
            .map(|(from, to)| (from.to_string(), to.to_string()))
            .collect::<Vec<_>>()
    );
}

#[test]
fn dependencies_use_one_temporary_sibling_only_for_cycles() {
    check_order(
        &plan(&[("a", "b"), ("b", "a")]),
        &[("a", "temp0"), ("b", "a"), ("temp0", "b")],
    );
    check_order(
        &plan(&[("a", "b"), ("b", "c"), ("c", "a")]),
        &[("a", "temp0"), ("c", "a"), ("b", "c"), ("temp0", "b")],
    );
    check_order(
        &plan(&[("a", "b"), ("b", "c"), ("d", "d")]),
        &[("b", "c"), ("a", "b")],
    );
}

#[test]
fn inverse_preserves_dependencies_and_omits_unchanged_sources() {
    let original = plan(&[("a", "b"), ("b", "c"), ("d", "d")]);
    let inverse = original.inverse();
    assert_eq!(inverse.changed_count(), 2);
    assert_eq!(inverse.inverse().renames(), &original.renames()[..2]);
    check_order(&inverse, &[("b", "a"), ("c", "b")]);
}

#[test]
fn duplicate_and_outside_targets_block_apply() {
    let rule = Rule {
        template: "b".into(),
        ..Rule::default()
    };
    let rows = preview_names(&["a", "b"], &["a", "b"], rule.clone());
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .all(|row| row.status == Status::Conflict("Multiple entries target this name"))
    );
    assert!(Plan::from_preview(&rows).is_none());
    let rows = preview_names(&["a"], &["a", "b"], rule);
    assert_eq!(
        rows[0].status,
        Status::Conflict("Name taken by an unselected entry")
    );
    assert!(Plan::from_preview(&rows).is_none());
}

#[test]
fn invalid_names_and_rules_block_apply() {
    for template in [
        " ",
        ".",
        "..",
        "../gone",
        "bad\0name",
        "{",
        "{unknown}",
        "{n:256}",
    ] {
        let rows = preview_names(
            &["a"],
            &[],
            Rule {
                template: template.into(),
                ..Rule::default()
            },
        );
        assert!(matches!(rows[0].status, Status::Invalid(_)), "{template:?}");
        assert!(Plan::from_preview(&rows).is_none());
    }
    let rows = preview_names(
        &["a"],
        &[],
        Rule {
            regex: true,
            find: "(".into(),
            ..Rule::default()
        },
    );
    assert!(matches!(rows[0].status, Status::Invalid(_)));
}

#[test]
fn templates_preserve_extensions_and_use_visible_counter_order() {
    let rows = preview_names(
        &["z.tar.gz", ".hidden", "a.JPG"],
        &[],
        Rule {
            template: "{name}-{n:3}".into(),
            start: 8,
            case: Case::Upper,
            ..Rule::default()
        },
    );
    let renames = Plan::from_preview(&rows).unwrap();
    assert_eq!(
        renames
            .renames()
            .iter()
            .map(|rename| rename.new.to_str().unwrap())
            .collect::<Vec<_>>(),
        ["Z.TAR-008.gz", ".HIDDEN-009", "A-010.JPG"]
    );
    let rows = preview_names(
        &["a.JPG"],
        &[],
        Rule {
            template: "{ext}-{n}".into(),
            include_extension: true,
            ..Rule::default()
        },
    );
    assert_eq!(rows[0].new.as_deref(), Some(OsStr::new("JPG-1")));
}

#[test]
fn regex_groups_and_literal_replacements_treat_dollar_differently() {
    let rows = preview_names(
        &["IMG-42.JPG"],
        &[],
        Rule {
            find: r"img-(\d+)\.jpg$".into(),
            replace: "Photo-$1.png".into(),
            regex: true,
            include_extension: true,
            ..Rule::default()
        },
    );
    assert_eq!(rows[0].new.as_deref(), Some(OsStr::new("Photo-42.png")));
    let rows = preview_names(
        &["A.txt"],
        &[],
        Rule {
            find: "a".into(),
            replace: "$1".into(),
            ..Rule::default()
        },
    );
    assert_eq!(rows[0].new.as_deref(), Some(OsStr::new("$1.txt")));
    let rows = preview_names(
        &["A.txt"],
        &[],
        Rule {
            find: "a".into(),
            match_case: true,
            ..Rule::default()
        },
    );
    assert_eq!(rows[0].status, Status::Unchanged);
}

#[cfg(unix)]
#[test]
fn invalid_utf8_is_reported_without_replacing_raw_bytes() {
    use std::os::unix::ffi::OsStringExt as _;
    let name = OsString::from_vec(b"name\xff.txt".to_vec());
    let rows = preview(
        &[Entry::from_raw(name.clone(), EntryKind::File)],
        &HashSet::new(),
        &Rule::default(),
    );
    assert_eq!(rows[0].old, name);
    assert!(matches!(rows[0].status, Status::Invalid(_)));
}

#[test]
fn preserves_original_suffix_bytes_and_treats_folder_names_as_stems() {
    let rule = Rule {
        template: "renamed-{n}".into(),
        ..Rule::default()
    };
    let rows = preview(
        &[
            Entry::new("a.txt ", EntryKind::File),
            Entry::new("photos.2024", EntryKind::Directory),
        ],
        &HashSet::new(),
        &rule,
    );
    assert_eq!(rows[0].new.as_deref(), Some(OsStr::new("renamed-1.txt ")));
    assert_eq!(rows[1].new.as_deref(), Some(OsStr::new("renamed-2")));
}

#[test]
fn intermediate_text_may_exceed_the_name_limit_but_not_the_work_bound() {
    // Find and replace shrinks each name back under 255 bytes, so only the
    // work bound can make a row invalid here.
    let shrink = |template: String| {
        preview_names(
            &["a.txt"],
            &[],
            Rule {
                template,
                find: "x+".into(),
                regex: true,
                replace: "short".into(),
                ..Rule::default()
            },
        )
        .remove(0)
    };
    assert_eq!(
        shrink("x".repeat(WORK_MAX)).new.as_deref(),
        Some(OsStr::new("short.txt"))
    );
    assert_eq!(
        shrink("x".repeat(WORK_MAX + 1)).status,
        Status::Invalid(NAME_TOO_LONG.into())
    );

    // Trimming shrinks a literal replacement of both dashes back to `a`.
    let pad = |spaces: usize| {
        preview_names(
            &["-a-"],
            &[],
            Rule {
                find: "-".into(),
                replace: " ".repeat(spaces),
                ..Rule::default()
            },
        )
        .remove(0)
    };
    assert_eq!(pad(1000).new.as_deref(), Some(OsStr::new("a")));
    assert_eq!(
        pad(WORK_MAX / 2).status,
        Status::Invalid(NAME_TOO_LONG.into())
    );

    // Each `$0` copies 1000 spaces. The longest expansion passes the bound
    // before any of it is built, though trimming would leave `a` unchanged.
    let expand = |references: usize| {
        preview_names(
            &["a"],
            &[],
            Rule {
                template: format!("{}{{name}}", " ".repeat(1000)),
                find: "^ +".into(),
                regex: true,
                replace: "${0}".repeat(references),
                ..Rule::default()
            },
        )
        .remove(0)
    };
    assert_eq!(expand(2).status, Status::Unchanged);
    assert_eq!(expand(66).status, Status::Invalid(NAME_TOO_LONG.into()));
}
