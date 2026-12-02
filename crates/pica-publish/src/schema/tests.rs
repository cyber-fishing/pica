use super::*;

const THEMES: &[Choice] = &[
    Choice {
        value: "light",
        label: "theme.light",
    },
    Choice {
        value: "dark",
        label: "theme.dark",
    },
];

fn schema() -> ConfigSchema {
    ConfigSchema {
        fields: vec![
            Field::text("name", "label.name").required(),
            Field::text("site", "label.site").kind(FieldKind::Url),
            Field::text("theme", "label.theme")
                .kind(FieldKind::Choice(THEMES))
                .initial(Initial::Text("light")),
            Field::text("strict", "label.strict")
                .kind(FieldKind::Flag)
                .advanced(),
            Field::text("force", "label.force")
                .kind(FieldKind::Flag)
                .one_shot(),
            Field::text("token", "label.token").kind(FieldKind::Secret),
        ],
    }
}

fn named(name: &str) -> ConfigValues {
    let mut values = ConfigValues::new();
    values.set_text("name", name);
    values
}

#[test]
fn initial_values_hold_only_the_fields_that_have_one() {
    let initial = schema().initial_values();
    assert_eq!(initial.text("theme"), "light");
    assert_eq!(initial.get("name"), None);
    assert_eq!(initial.get("token"), None);
}

#[test]
fn validation_trims_fills_flags_and_drops_empty_optionals() {
    let mut values = named("  笔记 🙂 站点  ");
    values.set_text("site", "  ");
    let checked = schema().validate(&values).expect("valid");
    assert_eq!(checked.text("name"), "笔记 🙂 站点");
    assert_eq!(checked.get("site"), None);
    assert_eq!(checked.get("theme"), None, "an unset choice stays unset");
    assert!(!checked.flag("strict"));
    assert!(checked.get("strict").is_some());
}

#[test]
fn every_error_branch_is_reported_with_the_field_key() {
    let schema = schema();
    let key = |key: &str| key.to_owned();
    assert_eq!(
        schema.validate(&ConfigValues::new()),
        Err(ConfigError::Missing { key: key("name") })
    );
    let mut values = named("a");
    values.set_text("stray", "x");
    assert_eq!(
        schema.validate(&values),
        Err(ConfigError::UnknownField { key: key("stray") })
    );
    let mut values = named("a");
    values.set_flag("site", true);
    assert_eq!(
        schema.validate(&values),
        Err(ConfigError::WrongKind { key: key("site") })
    );
    let mut values = named("a");
    values.set_text("strict", "yes");
    assert_eq!(
        schema.validate(&values),
        Err(ConfigError::WrongKind { key: key("strict") })
    );
    let mut values = named("a");
    values.set_text("theme", "sepia");
    assert_eq!(
        schema.validate(&values),
        Err(ConfigError::NotAChoice { key: key("theme") })
    );
    let mut values = named("a");
    values.set_text("token", "ghp_example");
    assert_eq!(
        schema.validate(&values),
        Err(ConfigError::SecretInValues { key: key("token") })
    );
}

#[test]
fn addresses_with_credentials_queries_or_other_schemes_are_refused() {
    let schema = schema();
    for bad in [
        "ftp://example.org/",
        "https://user:pass@example.org/",
        "https://example.org/?token=abc",
        "https://example.org/#frag",
        "not an address",
        "https:///",
    ] {
        let mut values = named("a");
        values.set_text("site", bad);
        assert_eq!(
            schema.validate(&values),
            Err(ConfigError::InvalidUrl {
                key: "site".to_owned()
            }),
            "{bad}"
        );
    }
    let mut values = named("a");
    values.set_text("site", "https://例え.example/笔记 🙂/");
    assert!(schema.validate(&values).is_ok());
}

#[test]
fn one_shot_and_advanced_fields_are_not_remembered() {
    let mut values = named("a");
    values.set_flag("force", true);
    values.set_flag("strict", true);
    let kept = schema().remembered(&values);
    assert_eq!(kept.get("force"), None);
    assert_eq!(kept.get("strict"), None);
    assert_eq!(kept.text("name"), "a");
}

#[test]
fn a_restored_state_never_presets_a_hidden_or_one_run_choice() {
    let advanced = Field::text("mode", "label.mode")
        .kind(FieldKind::Choice(THEMES))
        .initial(Initial::Text("dark"))
        .advanced();
    let mut schema = schema();
    schema.fields.push(advanced);
    let mut forged = named("  笔记 🙂 站点 ");
    forged.set_flag("force", true);
    forged.set_flag("strict", true);
    forged.set_text("mode", "light");
    forged.set_text("theme", "dark");
    let restored = schema.restore(&forged).expect("valid");
    assert_eq!(restored.text("name"), "笔记 🙂 站点");
    assert_eq!(restored.text("theme"), "dark", "a kept choice is restored");
    assert!(!restored.flag("force"));
    assert!(!restored.flag("strict"));
    assert_eq!(
        restored.text("mode"),
        "dark",
        "advanced starts at its initial value"
    );
    assert_eq!(restored.get("site"), None);
}

#[test]
fn a_restored_state_must_still_be_valid() {
    let mut forged = named("a");
    forged.set_text("site", "https://example.org/?token=x");
    assert!(matches!(
        schema().restore(&forged),
        Err(ConfigError::InvalidUrl { .. })
    ));
    let mut unknown = named("a");
    unknown.set_text("elsewhere", "x");
    assert!(matches!(
        schema().restore(&unknown),
        Err(ConfigError::UnknownField { .. })
    ));
    assert!(matches!(
        schema().restore(&ConfigValues::new()),
        Err(ConfigError::Missing { .. })
    ));
}
