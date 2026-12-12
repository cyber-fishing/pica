use super::PackError;

pub(super) fn validate_slug(
    field: &'static str,
    value: &str,
    max_len: usize,
) -> Result<(), PackError> {
    if value.is_empty() || value.len() > max_len {
        return Err(PackError::InvalidField {
            field,
            reason: format!("must be 1..={max_len} ASCII characters"),
        });
    }
    if value.contains("..") || value.contains('/') || value.contains('\\') {
        return Err(PackError::UnsafePath {
            field,
            reason: "identifier must not contain path separators or '..'",
        });
    }
    let Some(first) = value.bytes().next() else {
        return Err(PackError::InvalidField {
            field,
            reason: "must not be empty".to_owned(),
        });
    };
    if !first.is_ascii_alphanumeric() {
        return Err(PackError::InvalidField {
            field,
            reason: "must start with an ASCII letter or digit".to_owned(),
        });
    }
    if !value
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(PackError::InvalidField {
            field,
            reason: "must contain only lowercase ASCII letters, digits, '.', '_' or '-'".to_owned(),
        });
    }
    Ok(())
}

pub(super) fn validate_version(version: &str) -> Result<(), PackError> {
    if version.is_empty() || version.len() > 40 {
        return Err(PackError::InvalidField {
            field: "version",
            reason: "version must be 1..=40 characters".to_owned(),
        });
    }
    if !version
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
    {
        return Err(PackError::InvalidField {
            field: "version",
            reason: "version contains invalid characters".to_owned(),
        });
    }
    Ok(())
}

pub(super) fn validate_display_text(
    field: &'static str,
    value: &str,
    max_bytes: usize,
    allow_empty: bool,
) -> Result<(), PackError> {
    if (!allow_empty && value.trim().is_empty()) || value.len() > max_bytes {
        return Err(PackError::InvalidField {
            field,
            reason: format!("length must be within 0..={max_bytes} bytes and non-blank"),
        });
    }
    if value.chars().any(char::is_control) {
        return Err(PackError::InvalidField {
            field,
            reason: "must not contain control characters".to_owned(),
        });
    }
    Ok(())
}

pub(super) fn validate_safe_filename_pattern(pattern: &str) -> Result<(), PackError> {
    if pattern.is_empty() || pattern.len() > 120 {
        return Err(PackError::InvalidField {
            field: "templates.filename_pattern",
            reason: "filename pattern must be 1..=120 bytes".to_owned(),
        });
    }
    if pattern.contains("..")
        || pattern.contains('/')
        || pattern.contains('\\')
        || pattern.contains('\0')
        || pattern.chars().any(char::is_control)
    {
        return Err(PackError::UnsafePath {
            field: "templates.filename_pattern",
            reason: "filename pattern must be a single filename without separators or '..'",
        });
    }
    Ok(())
}
