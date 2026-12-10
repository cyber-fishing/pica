//! Configurable AI publish templates and prompt specifications persisted under
//! `[ai_prompts]` in `settings.toml`.
//!
//! Each [`PromptTemplate`] defines how an external AI agent should write and
//! structure a Markdown artifact (`daily-brief`, `tech-research`,
//! `paper-reading`, `meeting-notes`, or any user-authored custom template),
//! where `pica artifact publish` files it, and which Frontmatter keys and
//! top-level headings must be present before publishing succeeds.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{SettingsError, SettingsSectionModel};

/// Maximum UTF-8 byte length for a template slug (`id`).
pub const PROMPT_TEMPLATE_ID_MAX_BYTES: usize = 64;
/// Maximum UTF-8 byte length for a template display name.
pub const PROMPT_TEMPLATE_NAME_MAX_BYTES: usize = 120;
/// Maximum UTF-8 byte length for a template short description.
pub const PROMPT_TEMPLATE_DESC_MAX_BYTES: usize = 300;
/// Maximum UTF-8 byte length for a template directory or filename pattern.
pub const PROMPT_TEMPLATE_PATH_MAX_BYTES: usize = 240;
/// Maximum UTF-8 byte length for a template prompt body (32 KiB).
pub const PROMPT_TEMPLATE_BODY_MAX_BYTES: usize = 32 * 1024;
/// Maximum UTF-8 byte length for a required frontmatter key or heading entry.
pub const PROMPT_TEMPLATE_RULE_ITEM_MAX_BYTES: usize = 128;

/// One reusable AI Markdown publishing template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptTemplate {
    /// Stable lowercase slug used on the CLI (e.g. `daily-brief`).
    pub id: String,
    /// Human-readable title displayed in Pica Settings and `pica prompt list`.
    pub name: String,
    /// Short one-line description of when to use this template.
    pub description: String,
    /// Workspace-relative target folder pattern (e.g. `00-日报`, may be empty for workspace root).
    pub output_dir_template: String,
    /// Target Markdown filename pattern (e.g. `{date}-{slug}.md`).
    pub filename_template: String,
    /// User's plain-language writing instructions injected into the AI context.
    pub prompt: String,
    /// Frontmatter keys that must be present and non-empty before publishing.
    pub required_frontmatter: Vec<String>,
    /// Heading titles that must appear in the document outline before publishing.
    pub required_headings: Vec<String>,
}

impl Default for PromptTemplate {
    fn default() -> Self {
        Self {
            id: "custom-report".to_owned(),
            name: "自定义报告".to_owned(),
            description: "自定义 Markdown 发布模板".to_owned(),
            output_dir_template: "reports".to_owned(),
            filename_template: "{date}-{slug}.md".to_owned(),
            prompt: "请输出结构清晰、简洁准确的 Markdown 文档，关键结论用表格或 Callout 突出，结尾给出可执行行动项。".to_owned(),
            required_frontmatter: vec!["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            required_headings: vec!["摘要".to_owned(), "核心内容".to_owned(), "行动项".to_owned()],
        }
    }
}

impl PromptTemplate {
    /// Combined workspace-relative target path pattern (e.g. `00-日报/{date}-{slug}.md`).
    #[must_use]
    pub fn target_path_pattern(&self) -> String {
        let dir = self.output_dir_template.trim().trim_matches('/');
        let file = self.filename_template.trim();
        if dir.is_empty() {
            file.to_owned()
        } else {
            format!("{dir}/{file}")
        }
    }

    /// Validates all fields of this template with dotted error paths rooted at `ai_prompts`.
    pub fn validate(&self) -> Result<(), SettingsError> {
        validate_template_id(&self.id)?;
        validate_single_line(
            &self.name,
            "ai_prompts.templates.name",
            PROMPT_TEMPLATE_NAME_MAX_BYTES,
            false,
        )?;
        validate_single_line(
            &self.description,
            "ai_prompts.templates.description",
            PROMPT_TEMPLATE_DESC_MAX_BYTES,
            true,
        )?;
        validate_output_dir_template(&self.output_dir_template)?;
        validate_filename_template(&self.filename_template)?;
        validate_prompt_body(&self.prompt)?;
        for key in &self.required_frontmatter {
            validate_single_line(
                key,
                "ai_prompts.templates.required_frontmatter",
                PROMPT_TEMPLATE_RULE_ITEM_MAX_BYTES,
                false,
            )?;
        }
        for heading in &self.required_headings {
            validate_single_line(
                heading,
                "ai_prompts.templates.required_headings",
                PROMPT_TEMPLATE_RULE_ITEM_MAX_BYTES,
                false,
            )?;
        }
        Ok(())
    }
}

/// Persisted AI publishing templates (`[ai_prompts]` in `settings.toml`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AiPromptsSettings {
    /// Ordered list of configured publishing templates.
    #[serde(default = "default_prompt_templates")]
    pub templates: Vec<PromptTemplate>,
}

impl Default for AiPromptsSettings {
    fn default() -> Self {
        Self {
            templates: default_prompt_templates(),
        }
    }
}

impl AiPromptsSettings {
    /// Returns `true` when the template list matches the built-in defaults verbatim.
    #[must_use]
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Looks up a template by slug (`id`), matching ASCII case-insensitively.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&PromptTemplate> {
        let needle = id.trim();
        self.templates
            .iter()
            .find(|tpl| tpl.id.eq_ignore_ascii_case(needle))
    }

    /// Looks up a mutable template by slug (`id`), matching ASCII case-insensitively.
    #[must_use]
    pub fn find_mut(&mut self, id: &str) -> Option<&mut PromptTemplate> {
        let needle = id.trim();
        self.templates
            .iter_mut()
            .find(|tpl| tpl.id.eq_ignore_ascii_case(needle))
    }

    /// Inserts `template` or replaces an existing template with the same `id`.
    pub fn upsert(&mut self, template: PromptTemplate) {
        if let Some(existing) = self.find_mut(&template.id) {
            *existing = template;
        } else {
            self.templates.push(template);
        }
    }

    /// Removes the template matching `id`. Returns `true` if a template was removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let needle = id.trim();
        let before = self.templates.len();
        self.templates
            .retain(|tpl| !tpl.id.eq_ignore_ascii_case(needle));
        self.templates.len() != before
    }

    /// Allocates a unique template slug starting from `base`.
    #[must_use]
    pub fn next_unique_id(&self, base: &str) -> String {
        let sanitized: String = base
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let seed = sanitized.trim_matches(['-', '_']);
        let seed = if seed.is_empty() { "template" } else { seed };
        let seed = truncate_ascii(seed, PROMPT_TEMPLATE_ID_MAX_BYTES.saturating_sub(6));
        if self.find(&seed).is_none() {
            return seed;
        }
        for idx in 2..=9999_u32 {
            let candidate = format!("{seed}-{idx}");
            if self.find(&candidate).is_none() {
                return candidate;
            }
        }
        format!("{seed}-new")
    }

    /// Duplicates the template matching `id` with a fresh unique slug and returns the new `id`.
    pub fn duplicate(&mut self, id: &str) -> Option<String> {
        let source = self.find(id)?.clone();
        let new_id = self.next_unique_id(&format!("{}-copy", source.id));
        let mut cloned = source;
        cloned.id = new_id.clone();
        cloned.name = truncate_utf8(
            &format!("{} (Copy)", cloned.name),
            PROMPT_TEMPLATE_NAME_MAX_BYTES,
        );
        self.templates.push(cloned);
        Some(new_id)
    }
}

impl SettingsSectionModel for AiPromptsSettings {
    const KEY: &'static str = "ai_prompts";

    fn validate(&self) -> Result<(), SettingsError> {
        let mut seen = BTreeSet::new();
        for template in &self.templates {
            template.validate()?;
            let key = template.id.to_ascii_lowercase();
            if !seen.insert(key) {
                return Err(SettingsError::InvalidValue {
                    field: "ai_prompts.templates.id",
                    reason: "template IDs must be unique",
                });
            }
        }
        Ok(())
    }
}

/// The four built-in practical AI publishing templates shipped with Pica.
#[must_use]
pub fn default_prompt_templates() -> Vec<PromptTemplate> {
    vec![
        PromptTemplate {
            id: "daily-brief".to_owned(),
            name: "每日简报".to_owned(),
            description: "每日要点、进展、风险与明日行动项简报".to_owned(),
            output_dir_template: "00-日报".to_owned(),
            filename_template: "{date}-{slug}.md".to_owned(),
            prompt: "请将输入素材整理为一份精炼、高信息密度的「每日简报」：\n\
1. 开头用 2-3 句话概括当日核心结论，并用表格汇总关键指标或任务状态。\n\
2. 按主题分条列出核心进展，避免空话与流水账；关键结论可用 ==高亮== 标出。\n\
3. 重要风险、阻塞或需要决策的事项使用 `> [!IMPORTANT]` 或 `> [!WARNING]` Callout 突出。\n\
4. 涉及内部缩写或生僻专业术语时，在文末用 `*[术语]: 简明解释` 名词解释语法标注。\n\
5. 「待办与行动项」使用 GFM 任务列表 `- [ ]` 写明责任人与预期完成时间。"
                .to_owned(),
            required_frontmatter: vec!["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            required_headings: vec![
                "今日概览".to_owned(),
                "核心进展".to_owned(),
                "待办与行动项".to_owned(),
            ],
        },
        PromptTemplate {
            id: "tech-research".to_owned(),
            name: "技术调研".to_owned(),
            description: "技术方案对比、架构设计与落地结论报告".to_owned(),
            output_dir_template: "10-技术调研".to_owned(),
            filename_template: "{date}-{slug}.md".to_owned(),
            prompt: "请撰写一份面向工程师的「技术调研报告」：\n\
1. 明确问题背景、约束条件与评估维度，先给结论再展开细节。\n\
2. 「方案对比」必须包含结构化 Markdown 对比表格（维度涵盖性能、复杂度、生态成熟度、维护成本与风险）。\n\
3. 涉及数据流或系统边界时，优先补充清晰的 Mermaid 流程图/时序图（```mermaid）。\n\
4. 关键权衡与踩坑提示使用 `> [!WARNING]` 或 `> [!TIP]` Callout；专业术语用 `*[Term]: 定义` 注释。\n\
5. 结尾给出明确的推荐方案、分阶段落地路径和可验证指标。"
                .to_owned(),
            required_frontmatter: vec!["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            required_headings: vec![
                "背景与目标".to_owned(),
                "方案对比".to_owned(),
                "结论与建议".to_owned(),
            ],
        },
        PromptTemplate {
            id: "paper-reading".to_owned(),
            name: "论文精读".to_owned(),
            description: "学术论文核心贡献、方法推导与实验复盘笔记".to_owned(),
            output_dir_template: "20-论文精读".to_owned(),
            filename_template: "{date}-{slug}.md".to_owned(),
            prompt: "请整理一份深入浅出的「论文精读笔记」：\n\
1. 在「核心贡献」中用 3-5 条要点提炼论文解决的问题、核心假设与突破点，关键洞见用 ==高亮== 标出。\n\
2. 在「方法与原理」中准确呈现模型结构与数学推导，行内公式用 `$...$`、独立公式用 `$$...$$`（兼容 RaTeX），必要时配 Mermaid 结构图。\n\
3. 在「实验与启发」中用表格汇总核心基准对比结果与消融实验结论，并客观指出局限性与可复现/可迁移的工程启发。\n\
4. 对论文专有名词或缩写补充 `*[Term]: 释义` 术语解释，引用原文细节可使用脚注 `[^1]`。"
                .to_owned(),
            required_frontmatter: vec!["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            required_headings: vec![
                "核心贡献".to_owned(),
                "方法与原理".to_owned(),
                "实验与启发".to_owned(),
            ],
        },
        PromptTemplate {
            id: "meeting-notes".to_owned(),
            name: "会议纪要".to_owned(),
            description: "会议议题、关键决议与负责人行动项记录".to_owned(),
            output_dir_template: "30-会议纪要".to_owned(),
            filename_template: "{date}-{slug}.md".to_owned(),
            prompt: "请将会议内容整理为清晰可追溯的「会议纪要」：\n\
1. 在「会议信息」中列出时间、参会人、主题与背景目标（可用简洁列表或表格）。\n\
2. 在「讨论要点」中按议题归纳各方观点、关键数据与已达成共识，未决分歧用 `> [!WARNING]` Callout 标注。\n\
3. 在「决议与行动项」中区分“已拍板决议”与“后续 Action Items”，行动项必须使用 `- [ ] [负责人] 事项（截止日期）` 格式。"
                .to_owned(),
            required_frontmatter: vec!["title".to_owned(), "date".to_owned(), "tags".to_owned()],
            required_headings: vec![
                "会议信息".to_owned(),
                "讨论要点".to_owned(),
                "决议与行动项".to_owned(),
            ],
        },
    ]
}

fn validate_template_id(raw: &str) -> Result<(), SettingsError> {
    if raw.is_empty() || raw.len() > PROMPT_TEMPLATE_ID_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.id",
            reason: "must be 1..=64 ASCII characters",
        });
    }
    let mut chars = raw.chars();
    let first_ok = chars
        .next()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    let rest_ok =
        chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !first_ok || !rest_ok {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.id",
            reason: "must start with a-z/0-9 and contain only lowercase ASCII letters, digits, '-' or '_'",
        });
    }
    Ok(())
}

fn validate_single_line(
    raw: &str,
    field: &'static str,
    max_bytes: usize,
    allow_empty: bool,
) -> Result<(), SettingsError> {
    let trimmed = raw.trim();
    if !allow_empty && trimmed.is_empty() {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "must not be empty",
        });
    }
    if raw.len() > max_bytes {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "exceeds maximum allowed length",
        });
    }
    if raw.chars().any(char::is_control) {
        return Err(SettingsError::InvalidValue {
            field,
            reason: "must be a single line without control characters",
        });
    }
    Ok(())
}

fn validate_output_dir_template(raw: &str) -> Result<(), SettingsError> {
    if raw.len() > PROMPT_TEMPLATE_PATH_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.output_dir_template",
            reason: "exceeds maximum allowed path length",
        });
    }
    if raw.is_empty() {
        return Ok(());
    }
    if raw.starts_with('/')
        || raw.ends_with('/')
        || raw.contains('\\')
        || raw.contains("//")
        || raw.chars().any(char::is_control)
    {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.output_dir_template",
            reason: "must be a workspace-relative folder path using '/' separators",
        });
    }
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SettingsError::InvalidValue {
                field: "ai_prompts.templates.output_dir_template",
                reason: "must not contain empty, '.' or '..' path segments",
            });
        }
    }
    Ok(())
}

fn validate_filename_template(raw: &str) -> Result<(), SettingsError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > PROMPT_TEMPLATE_PATH_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.filename_template",
            reason: "must be a non-empty Markdown filename pattern",
        });
    }
    if trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.chars().any(char::is_control)
    {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.filename_template",
            reason: "must be a plain filename without path separators or '..'",
        });
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with(".md") && !lower.ends_with(".markdown") {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.filename_template",
            reason: "must end with .md or .markdown",
        });
    }
    Ok(())
}

fn validate_prompt_body(raw: &str) -> Result<(), SettingsError> {
    if raw.trim().is_empty() {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.prompt",
            reason: "must not be empty",
        });
    }
    if raw.len() > PROMPT_TEMPLATE_BODY_MAX_BYTES {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.prompt",
            reason: "exceeds 32 KiB limit",
        });
    }
    if raw.contains('\0') {
        return Err(SettingsError::InvalidValue {
            field: "ai_prompts.templates.prompt",
            reason: "must not contain NUL bytes",
        });
    }
    Ok(())
}

fn truncate_ascii(input: &str, max_bytes: usize) -> String {
    input.chars().take(max_bytes).collect()
}

fn truncate_utf8(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    input[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Settings;

    #[test]
    fn built_in_defaults_cover_four_templates_and_validate() {
        let prompts = AiPromptsSettings::default();
        assert_eq!(prompts.templates.len(), 4);
        assert!(prompts.validate().is_ok());
        for id in [
            "daily-brief",
            "tech-research",
            "paper-reading",
            "meeting-notes",
        ] {
            let tpl = prompts.find(id).expect("default template present");
            assert!(!tpl.name.is_empty());
            assert!(!tpl.prompt.is_empty());
            assert!(tpl.target_path_pattern().ends_with(".md"));
        }
    }

    #[test]
    fn crud_helpers_and_toml_round_trip_work() {
        let mut settings = Settings::default();
        assert!(settings.ai_prompts.is_default());
        let default_toml = settings.to_toml().expect("default toml");
        assert!(!default_toml.contains("[ai_prompts]"));

        let copied_id = settings
            .ai_prompts
            .duplicate("daily-brief")
            .expect("duplicate daily-brief");
        assert_eq!(copied_id, "daily-brief-copy");
        assert!(!settings.ai_prompts.is_default());

        let mut custom = PromptTemplate {
            id: "weekly-sync".to_owned(),
            name: "周报".to_owned(),
            description: "团队每周同步".to_owned(),
            output_dir_template: "01-周报".to_owned(),
            filename_template: "{date}-{slug}.md".to_owned(),
            prompt: "按项目汇总本周完成与下周计划。".to_owned(),
            required_frontmatter: vec!["title".to_owned(), "date".to_owned()],
            required_headings: vec!["本周总结".to_owned(), "下周计划".to_owned()],
        };
        settings.ai_prompts.upsert(custom.clone());
        assert_eq!(settings.ai_prompts.templates.len(), 6);

        custom.name = "研发周报".to_owned();
        settings.ai_prompts.upsert(custom);
        assert_eq!(
            settings
                .ai_prompts
                .find("weekly-sync")
                .map(|t| t.name.as_str()),
            Some("研发周报")
        );

        let encoded = settings.to_toml().expect("serialize customized prompts");
        assert!(encoded.contains("[[ai_prompts.templates]]"), "{encoded}");
        let reloaded = Settings::from_toml(&encoded).expect("reload customized prompts");
        assert_eq!(reloaded, settings);

        assert!(settings.ai_prompts.remove("weekly-sync"));
        assert!(settings.ai_prompts.find("weekly-sync").is_none());
    }

    #[test]
    fn validation_rejects_bad_ids_paths_duplicates_and_empty_prompts() {
        let mut dup = AiPromptsSettings::default();
        dup.templates.push(dup.templates[0].clone());
        assert!(matches!(
            dup.validate(),
            Err(SettingsError::InvalidValue {
                field: "ai_prompts.templates.id",
                ..
            })
        ));

        for bad_id in ["", "Upper", "-lead", "has space", "a/b"] {
            let tpl = PromptTemplate {
                id: bad_id.to_owned(),
                ..PromptTemplate::default()
            };
            assert!(
                matches!(
                    tpl.validate(),
                    Err(SettingsError::InvalidValue {
                        field: "ai_prompts.templates.id",
                        ..
                    })
                ),
                "{bad_id}"
            );
        }

        for bad_dir in ["/abs", "../escape", "a//b", "a\\b", "."] {
            let tpl = PromptTemplate {
                output_dir_template: bad_dir.to_owned(),
                ..PromptTemplate::default()
            };
            assert!(
                matches!(
                    tpl.validate(),
                    Err(SettingsError::InvalidValue {
                        field: "ai_prompts.templates.output_dir_template",
                        ..
                    })
                ),
                "{bad_dir}"
            );
        }

        for bad_file in ["", "no-ext.txt", "sub/file.md", "../evil.md"] {
            let tpl = PromptTemplate {
                filename_template: bad_file.to_owned(),
                ..PromptTemplate::default()
            };
            assert!(
                matches!(
                    tpl.validate(),
                    Err(SettingsError::InvalidValue {
                        field: "ai_prompts.templates.filename_template",
                        ..
                    })
                ),
                "{bad_file}"
            );
        }

        let empty_prompt = PromptTemplate {
            prompt: "   ".to_owned(),
            ..PromptTemplate::default()
        };
        assert!(matches!(
            empty_prompt.validate(),
            Err(SettingsError::InvalidValue {
                field: "ai_prompts.templates.prompt",
                ..
            })
        ));
    }

    #[test]
    fn version_fifteen_migrates_with_default_ai_prompts() {
        let loaded = Settings::from_toml("version = 15\n[general]\nlanguage = 'zh-CN'\n")
            .expect("migrate v15");
        assert_eq!(loaded.ai_prompts, AiPromptsSettings::default());
        assert_eq!(loaded.ai_prompts.templates.len(), 4);
    }
}
