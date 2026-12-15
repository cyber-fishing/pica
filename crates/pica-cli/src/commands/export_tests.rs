#![allow(clippy::panic)]

use clap::ValueEnum;

use super::*;

#[test]
fn cli_names_map_to_all_export_formats_and_the_json_ast() {
    let mut converted = Vec::new();
    for &target in TargetFormat::value_variants() {
        let Some(value) = target.to_possible_value() else {
            panic!("missing CLI value for {target:?}");
        };
        if let Some(format) = pandoc_format(target) {
            assert_eq!(value.get_name(), format.name());
            converted.push(format);
        } else {
            assert_eq!(target, TargetFormat::Json);
            assert_eq!(value.get_name(), "json");
        }
    }
    assert_eq!(converted.len(), ExportFormat::ALL.len());
    assert!(
        ExportFormat::ALL
            .iter()
            .all(|format| converted.contains(format))
    );
}
