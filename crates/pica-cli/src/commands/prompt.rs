//! AI publish template inspection and prompt + syntax cheat-sheet export (`pica prompt`).

use std::fmt::Write as _;
use std::io::Write;
use std::path::Path;

use pica_settings::{PromptTemplate, Settings, SettingsStore};
use serde_json::{Value, json};

use crate::cli::{PromptAction, PromptArgs};
use crate::commands::Outcome;
use crate::error::CliError;

fn open_store(config_dir: Option<&Path>) -> SettingsStore {
    match config_dir {
        Some(dir) => SettingsStore::load(dir.join("settings.toml")),
        None => SettingsStore::user(),
    }
}

fn write_json(output: &mut dyn Write, value: &Value) -> Result<(), CliError> {
    serde_json::to_writer_pretty(&mut *output, value)?;
    writeln!(output).map_err(|source| CliError::io("writing output", source))?;
    Ok(())
}

fn template_summary_json(tpl: &PromptTemplate) -> Value {
    json!({
        "id": tpl.id,
        "name": tpl.name,
        "description": tpl.description,
        "output_dir_template": tpl.output_dir_template,
        "filename_template": tpl.filename_template,
        "target_path_pattern": tpl.target_path_pattern(),
        "required_frontmatter": tpl.required_frontmatter,
        "required_headings": tpl.required_headings,
    })
}

/// Active feature flags reflected into the injected Pica syntax cheat-sheet.
struct ActiveSyntaxFeatures {
    math_preview: bool,
    mermaid: bool,
    markdown_checks: bool,
    asset_directory: String,
    workspace_glossary_present: bool,
}

impl ActiveSyntaxFeatures {
    fn from_settings(settings: &Settings, workspace: Option<&Path>) -> Self {
        let workspace_glossary_present = workspace.is_some_and(|dir| {
            dir.join(pica_workspace::GLOSSARY_VAULT_DIR).is_dir()
                || dir.join(pica_workspace::LEGACY_GLOSSARY_FILE).is_file()
        });
        Self {
            math_preview: settings.plugins.enabled("math_preview"),
            mermaid: settings.plugins.enabled("mermaid"),
            markdown_checks: settings.plugins.enabled("markdown_checks"),
            asset_directory: settings.files.asset_directory.clone(),
            workspace_glossary_present,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "callouts": true,
            "highlight": true,
            "glossary": true,
            "footnotes": true,
            "math_preview_plugin": self.math_preview,
            "mermaid_plugin": self.mermaid,
            "markdown_checks_plugin": self.markdown_checks,
            "asset_directory": self.asset_directory,
            "workspace_glossary_present": self.workspace_glossary_present,
        })
    }
}

/// Builds the Pica enhanced-syntax cheat-sheet tailored to active settings and workspace.
fn build_syntax_cheatsheet(tpl: &PromptTemplate, features: &ActiveSyntaxFeatures) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "## Pica Enhanced Markdown Syntax Cheat-Sheet");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- **Frontmatter**: Leading YAML (`---`) or TOML (`+++`) block at line 1."
    );
    if !tpl.required_frontmatter.is_empty() {
        let _ = writeln!(
            out,
            "  - Required non-empty keys for `{}`: `{}`",
            tpl.id,
            tpl.required_frontmatter.join("`, `")
        );
    }
    let _ = writeln!(
        out,
        "- **Callouts**: Use GitHub/Obsidian alert blockquotes: `> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`, `> [!WARNING]`, `> [!CAUTION]`."
    );
    let math_status = if features.math_preview {
        "enabled"
    } else {
        "supported in parser; live preview plugin currently disabled"
    };
    let _ = writeln!(
        out,
        "- **Math (RaTeX, {math_status})**: Inline `$E = mc^2$` or `\\(...\\)`; display `$$\\sum_{{i=1}}^n x_i$$` or `\\[...\\]`."
    );
    let mermaid_status = if features.mermaid {
        "enabled"
    } else {
        "supported in parser; live diagram plugin currently disabled"
    };
    let _ = writeln!(
        out,
        "- **Mermaid Diagrams ({mermaid_status})**: Fenced ```` ```mermaid ```` blocks (`flowchart`, `sequenceDiagram`, `classDiagram`, `stateDiagram-v2`, `erDiagram`, `gantt`, `pie`)."
    );
    let _ = writeln!(
        out,
        "- **Inline Enhancements**: Highlight `==key takeaway==`, strikethrough `~~old~~`, superscript `x^2^`, subscript `H~2~O`, GFM tables, and task lists (`- [ ]` / `- [x]`)."
    );
    let glossary_note = if features.workspace_glossary_present {
        "workspace `.pica-glossary/` or `.pica-glossary.md` detected; reference known terms via `[[term:Term]]` / `[[term:Term|Display]]` and check mastered status with `pica glossary lookup`"
    } else {
        "reference terms inline with `[[term:Term]]` and place ad-hoc `*[Term]: Concise definition` definitions at the end of the document"
    };
    let _ = writeln!(
        out,
        "- **Glossary & Footnotes**: Define terms with `*[Term]: Concise definition` ({glossary_note}); add footnotes with `[^1]` and `[^1]: Footnote detail`."
    );
    let _ = writeln!(
        out,
        "- **Local Media Links**: Reference local images via workspace-relative paths only (e.g. `{}/images/...` or relative to `{}`); never emit absolute filesystem paths or broken local image targets (verified automatically on `pica artifact publish`).",
        features.asset_directory,
        tpl.target_path_pattern()
    );
    if features.markdown_checks {
        let _ = writeln!(
            out,
            "- **Lint Hygiene**: Workspace Markdown checks are active; keep clean heading hierarchy and balanced fences."
        );
    }
    out
}

/// Builds the complete ready-to-inject prompt text for `tpl`.
fn build_full_prompt(tpl: &PromptTemplate, cheatsheet: &str) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Pica Publish Template: {} (`{}`)", tpl.name, tpl.id);
    if !tpl.description.trim().is_empty() {
        let _ = writeln!(out, "> {}", tpl.description.trim());
    }
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- Target Path Pattern: `{}`",
        tpl.target_path_pattern()
    );
    if !tpl.required_frontmatter.is_empty() {
        let _ = writeln!(
            out,
            "- Required Frontmatter Keys: `{}`",
            tpl.required_frontmatter.join("`, `")
        );
    }
    if !tpl.required_headings.is_empty() {
        let _ = writeln!(
            out,
            "- Required Headings: `{}`",
            tpl.required_headings.join("`, `")
        );
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "## Writing Instructions");
    let _ = writeln!(out);
    let _ = writeln!(out, "{}", tpl.prompt.trim());
    let _ = writeln!(out);
    out.push_str(cheatsheet);
    out
}

/// Runs `pica prompt <ACTION>`.
pub fn run(args: &PromptArgs, output: &mut dyn Write) -> Result<Outcome, CliError> {
    let store = open_store(args.config_dir.as_deref());
    let settings = store.settings();
    let config_path = store.path().map(|p| p.display().to_string());

    match &args.action {
        PromptAction::List => {
            if args.json {
                let templates: Vec<Value> = settings
                    .ai_prompts
                    .templates
                    .iter()
                    .map(template_summary_json)
                    .collect();
                write_json(
                    output,
                    &json!({
                        "config_path": config_path,
                        "templates": templates,
                    }),
                )?;
            } else if settings.ai_prompts.templates.is_empty() {
                writeln!(output, "no prompt templates configured")
                    .map_err(|e| CliError::io("writing output", e))?;
            } else {
                for tpl in &settings.ai_prompts.templates {
                    writeln!(
                        output,
                        "{:<18} {:<14} {:<32} {}",
                        tpl.id,
                        tpl.name,
                        tpl.target_path_pattern(),
                        tpl.description
                    )
                    .map_err(|e| CliError::io("writing output", e))?;
                }
            }
            Ok(Outcome::Success)
        }
        PromptAction::Show {
            template,
            workspace,
        } => {
            let Some(tpl) = settings.ai_prompts.find(template) else {
                let available: Vec<&str> = settings
                    .ai_prompts
                    .templates
                    .iter()
                    .map(|t| t.id.as_str())
                    .collect();
                return Err(CliError::Usage(format!(
                    "unknown prompt template '{template}' (available: {})",
                    if available.is_empty() {
                        "(none)".to_owned()
                    } else {
                        available.join(", ")
                    }
                )));
            };
            let features = ActiveSyntaxFeatures::from_settings(settings, workspace.as_deref());
            let cheatsheet = build_syntax_cheatsheet(tpl, &features);
            let full_prompt = build_full_prompt(tpl, &cheatsheet);

            if args.json {
                let mut tpl_json = template_summary_json(tpl);
                if let Some(obj) = tpl_json.as_object_mut() {
                    obj.insert("prompt".to_owned(), json!(tpl.prompt));
                }
                write_json(
                    output,
                    &json!({
                        "config_path": config_path,
                        "template": tpl_json,
                        "active_features": features.to_json(),
                        "syntax_cheatsheet": cheatsheet,
                        "full_prompt": full_prompt,
                    }),
                )?;
            } else {
                output
                    .write_all(full_prompt.as_bytes())
                    .map_err(|e| CliError::io("writing output", e))?;
                if !full_prompt.ends_with('\n') {
                    writeln!(output).map_err(|e| CliError::io("writing output", e))?;
                }
            }
            Ok(Outcome::Success)
        }
    }
}
