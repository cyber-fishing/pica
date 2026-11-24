//! HTML5 named-entity decoding with complete multi-scalar values.
//!
//! `html-escape` supplies the standard single-scalar table. Its 0.2 table
//! truncates values that contain multiple Unicode scalars, so those standard
//! values are corrected here rather than losing source semantics.

pub(super) fn decode(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut cursor = 0;
    while let Some(relative_start) = source[cursor..].find('&') {
        let start = cursor + relative_start;
        output.push_str(&source[cursor..start]);
        let Some(relative_end) = source[start..].find(';') else {
            output.push_str(&source[start..]);
            return output;
        };
        let end = start + relative_end + 1;
        let entity = &source[start..end];
        let name = &entity[1..entity.len() - 1];
        let named = !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric());
        let numeric = name.strip_prefix('#').is_some_and(|digits| {
            let digits = digits.strip_prefix(['x', 'X']).unwrap_or(digits);
            !digits.is_empty()
                && digits.bytes().all(|byte| {
                    if name.starts_with("#x") || name.starts_with("#X") {
                        byte.is_ascii_hexdigit()
                    } else {
                        byte.is_ascii_digit()
                    }
                })
        });
        if named || numeric {
            if let Some(decoded) = multi_scalar(name) {
                output.push_str(decoded);
            } else {
                output.push_str(&html_escape::decode_html_entities(entity));
            }
            cursor = end;
        } else {
            output.push('&');
            cursor = start + 1;
        }
    }
    output.push_str(&source[cursor..]);
    output
}

fn multi_scalar(name: &str) -> Option<&'static str> {
    Some(match name {
        "NotEqualTilde" => "≂̸",
        "NotGreaterFullEqual" => "≧̸",
        "NotGreaterGreater" => "≫̸",
        "NotGreaterSlantEqual" => "⩾̸",
        "NotHumpDownHump" => "≎̸",
        "NotHumpEqual" => "≏̸",
        "NotLeftTriangleBar" => "⧏̸",
        "NotLessLess" => "≪̸",
        "NotLessSlantEqual" => "⩽̸",
        "NotNestedGreaterGreater" => "⪢̸",
        "NotNestedLessLess" => "⪡̸",
        "NotPrecedesEqual" => "⪯̸",
        "NotRightTriangleBar" => "⧐̸",
        "NotSquareSubset" => "⊏̸",
        "NotSquareSuperset" => "⊐̸",
        "NotSubset" => "⊂⃒",
        "NotSucceedsEqual" => "⪰̸",
        "NotSucceedsTilde" => "≿̸",
        "NotSuperset" => "⊃⃒",
        "ThickSpace" => "  ",
        "acE" => "∾̳",
        "bne" => "=⃥",
        "bnequiv" => "≡⃥",
        "caps" => "∩︀",
        "cups" => "∪︀",
        "fjlig" => "fj",
        "gesl" => "⋛︀",
        "gvertneqq" => "≩︀",
        "gvnE" => "≩︀",
        "lates" => "⪭︀",
        "lesg" => "⋚︀",
        "lvertneqq" => "≨︀",
        "lvnE" => "≨︀",
        "nGg" => "⋙̸",
        "nGt" => "≫⃒",
        "nGtv" => "≫̸",
        "nLl" => "⋘̸",
        "nLt" => "≪⃒",
        "nLtv" => "≪̸",
        "nang" => "∠⃒",
        "napE" => "⩰̸",
        "napid" => "≋̸",
        "nbump" => "≎̸",
        "nbumpe" => "≏̸",
        "ncongdot" => "⩭̸",
        "nedot" => "≐̸",
        "nesim" => "≂̸",
        "ngE" => "≧̸",
        "ngeqq" => "≧̸",
        "ngeqslant" => "⩾̸",
        "nges" => "⩾̸",
        "nlE" => "≦̸",
        "nleqq" => "≦̸",
        "nleqslant" => "⩽̸",
        "nles" => "⩽̸",
        "notinE" => "⋹̸",
        "notindot" => "⋵̸",
        "nparsl" => "⫽⃥",
        "npart" => "∂̸",
        "npre" => "⪯̸",
        "npreceq" => "⪯̸",
        "nrarrc" => "⤳̸",
        "nrarrw" => "↝̸",
        "nsce" => "⪰̸",
        "nsubE" => "⫅̸",
        "nsubset" => "⊂⃒",
        "nsubseteqq" => "⫅̸",
        "nsucceq" => "⪰̸",
        "nsupE" => "⫆̸",
        "nsupset" => "⊃⃒",
        "nsupseteqq" => "⫆̸",
        "nvap" => "≍⃒",
        "nvge" => "≥⃒",
        "nvgt" => ">⃒",
        "nvle" => "≤⃒",
        "nvlt" => "<⃒",
        "nvltrie" => "⊴⃒",
        "nvrtrie" => "⊵⃒",
        "nvsim" => "∼⃒",
        "race" => "∽̱",
        "smtes" => "⪬︀",
        "sqcaps" => "⊓︀",
        "sqcups" => "⊔︀",
        "varsubsetneq" => "⊊︀",
        "varsubsetneqq" => "⫋︀",
        "varsupsetneq" => "⊋︀",
        "varsupsetneqq" => "⫌︀",
        "vnsub" => "⊂⃒",
        "vnsup" => "⊃⃒",
        "vsubnE" => "⫋︀",
        "vsubne" => "⊊︀",
        "vsupnE" => "⫌︀",
        "vsupne" => "⊋︀",
        _ => return None,
    })
}
