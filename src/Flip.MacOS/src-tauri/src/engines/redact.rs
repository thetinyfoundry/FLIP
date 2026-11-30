use serde::Deserialize;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OcrWord {
    pub text: String,
    #[serde(rename = "box")]
    pub bbox: [f64; 4],
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OcrLine {
    pub words: Vec<OcrWord>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct OcrBoxes {
    pub width: u32,
    pub height: u32,
    pub lines: Vec<OcrLine>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SensitiveKind {
    Iban,
    Card,
    Email,
    TaxCode,
    VatNumber,
    Phone,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub kind: SensitiveKind,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

const DETECTORS: [(SensitiveKind, usize); 6] = [
    (SensitiveKind::Iban, 9),
    (SensitiveKind::Card, 5),
    (SensitiveKind::Email, 1),
    (SensitiveKind::TaxCode, 1),
    (SensitiveKind::VatNumber, 3),
    (SensitiveKind::Phone, 4),
];

const LEADING_TRIM: &[char] = &[',', ';', ':', '(', ')', '[', ']', '<', '>', '"', '\''];
const TRAILING_TRIM: &[char] = &[',', ';', ':', '(', ')', '[', ']', '<', '>', '"', '\'', '.'];

const CF_ODD_VALUES: [u8; 36] = [
    1, 0, 5, 7, 9, 13, 15, 17, 19, 21, 1, 0, 5, 7, 9, 13, 15, 17, 19, 21, 2, 4, 18, 20, 11, 3, 6, 8, 12,
    14, 16, 10, 22, 25, 24, 23,
];
const CF_EVEN_VALUES: [u8; 36] = [
    0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
    19, 20, 21, 22, 23, 24, 25,
];
const CF_DIGIT_SLOT: &[u8] = b"0123456789LMNPQRSTUV";
const CF_MONTH_SLOT: &[u8] = b"ABCDEHLMPRST";

pub fn find_sensitive(ocr: &OcrBoxes) -> Vec<Region> {
    let mut regions = Vec::new();
    for line in &ocr.lines {
        regions.extend(scan_line(line));
    }
    regions
}

fn scan_line(line: &OcrLine) -> Vec<Region> {
    let texts: Vec<&str> = line.words.iter().map(|word| clean_word(&word.text)).collect();
    let mut claimed = vec![false; texts.len()];
    let mut found: Vec<(usize, Region)> = Vec::new();
    for &(kind, max_words) in &DETECTORS {
        claim_windows(kind, max_words, &texts, &line.words, &mut claimed, &mut found);
    }
    found.sort_by_key(|(start, _)| *start);
    found.into_iter().map(|(_, region)| region).collect()
}

fn claim_windows(
    kind: SensitiveKind,
    max_words: usize,
    texts: &[&str],
    words: &[OcrWord],
    claimed: &mut [bool],
    found: &mut Vec<(usize, Region)>,
) {
    let mut start = 0;
    while start < texts.len() {
        let mut matched = None;
        if !claimed[start] {
            let limit = max_words.min(texts.len() - start);
            for len in (1..=limit).rev() {
                let end = start + len;
                if claimed[start..end].iter().any(|slot| *slot)
                    || texts[start..end].iter().any(|text| text.is_empty())
                {
                    continue;
                }
                if window_matches(kind, &texts[start..end]) {
                    matched = Some(len);
                    break;
                }
            }
        }
        match matched {
            Some(len) => {
                let end = start + len;
                for slot in &mut claimed[start..end] {
                    *slot = true;
                }
                found.push((start, union_region(kind, &words[start..end])));
                start = end;
            }
            None => start += 1,
        }
    }
}

fn window_matches(kind: SensitiveKind, window: &[&str]) -> bool {
    match kind {
        SensitiveKind::Iban => iban_window_valid(window),
        SensitiveKind::Card => card_window_valid(window),
        SensitiveKind::Email => email_window_valid(window),
        SensitiveKind::TaxCode => tax_code_window_valid(window),
        SensitiveKind::VatNumber => vat_window_valid(window),
        SensitiveKind::Phone => phone_window_valid(window),
    }
}

fn clean_word(raw: &str) -> &str {
    raw.trim()
        .trim_start_matches(LEADING_TRIM)
        .trim_end_matches(TRAILING_TRIM)
}

fn union_region(kind: SensitiveKind, words: &[OcrWord]) -> Region {
    let first = words.first().map_or([0.0; 4], |word| word.bbox);
    let mut x0 = first[0];
    let mut y0 = first[1];
    let mut x1 = first[0] + first[2];
    let mut y1 = first[1] + first[3];
    for word in words {
        let [x, y, w, h] = word.bbox;
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x + w);
        y1 = y1.max(y + h);
    }
    Region {
        kind,
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

fn iban_window_valid(window: &[&str]) -> bool {
    let mut joined = String::new();
    for text in window {
        joined.push_str(text);
    }
    iban_valid(strip_iban_label(&joined))
}

fn strip_iban_label(text: &str) -> &str {
    let mut rest = text;
    if rest
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("iban"))
    {
        rest = &rest[4..];
    }
    rest.trim_start_matches(':')
}

fn iban_valid(candidate: &str) -> bool {
    iban_shape(candidate) && iban_mod97(candidate) == 1
}

fn iban_shape(candidate: &str) -> bool {
    let bytes = candidate.as_bytes();
    (15..=34).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes[1].is_ascii_uppercase()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4..]
            .iter()
            .all(|byte| byte.is_ascii_digit() || byte.is_ascii_uppercase())
}

fn iban_mod97(candidate: &str) -> u32 {
    let mut remainder: u32 = 0;
    let rearranged = candidate[4..].chars().chain(candidate[..4].chars());
    for ch in rearranged {
        let value = match ch {
            '0'..='9' => ch as u32 - '0' as u32,
            'A'..='Z' => ch as u32 - 'A' as u32 + 10,
            _ => return u32::MAX,
        };
        if value < 10 {
            remainder = (remainder * 10 + value) % 97;
        } else {
            remainder = (remainder * 100 + value) % 97;
        }
    }
    remainder
}

fn card_window_valid(window: &[&str]) -> bool {
    let mut digits = String::new();
    for text in window {
        if text.starts_with('-') || text.ends_with('-') {
            return false;
        }
        for ch in text.chars() {
            if ch == '-' {
                continue;
            }
            if !ch.is_ascii_digit() {
                return false;
            }
            digits.push(ch);
        }
    }
    card_digits_valid(&digits)
}

fn card_digits_valid(digits: &str) -> bool {
    if !(13..=19).contains(&digits.len()) {
        return false;
    }
    let mut chars = digits.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if chars.all(|ch| ch == first) {
        return false;
    }
    luhn_valid(digits)
}

fn luhn_valid(digits: &str) -> bool {
    let mut sum: u32 = 0;
    let mut double = false;
    for ch in digits.chars().rev() {
        let mut value = ch.to_digit(10).unwrap_or(0);
        if double {
            value *= 2;
            if value > 9 {
                value -= 9;
            }
        }
        sum += value;
        double = !double;
    }
    sum.is_multiple_of(10)
}

fn email_window_valid(window: &[&str]) -> bool {
    match window {
        [word] => email_word_valid(word),
        _ => false,
    }
}

fn email_word_valid(word: &str) -> bool {
    let candidate = match word.find([':', '=']) {
        Some(index) => &word[index + 1..],
        None => word,
    };
    let Some((local, domain)) = candidate.split_once('@') else {
        return false;
    };
    if domain.contains('@') || !(1..=64).contains(&local.len()) {
        return false;
    }
    if !local
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || "._%+-".contains(ch))
    {
        return false;
    }
    if !domain
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '.')
    {
        return false;
    }
    if !domain.split('.').all(|label| !label.is_empty()) {
        return false;
    }
    let Some((_, last)) = domain.rsplit_once('.') else {
        return false;
    };
    last.len() >= 2 && last.chars().all(|ch| ch.is_ascii_alphabetic())
}

fn tax_code_window_valid(window: &[&str]) -> bool {
    match window {
        [word] => tax_code_valid(word),
        _ => false,
    }
}

fn tax_code_valid(word: &str) -> bool {
    if word.len() != 16 || !word.is_ascii() {
        return false;
    }
    let upper = word.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    let shape_ok = bytes[..6].iter().all(|byte| byte.is_ascii_uppercase())
        && CF_DIGIT_SLOT.contains(&bytes[6])
        && CF_DIGIT_SLOT.contains(&bytes[7])
        && CF_MONTH_SLOT.contains(&bytes[8])
        && CF_DIGIT_SLOT.contains(&bytes[9])
        && CF_DIGIT_SLOT.contains(&bytes[10])
        && bytes[11].is_ascii_uppercase()
        && CF_DIGIT_SLOT.contains(&bytes[12])
        && CF_DIGIT_SLOT.contains(&bytes[13])
        && CF_DIGIT_SLOT.contains(&bytes[14])
        && bytes[15].is_ascii_uppercase();
    shape_ok && cf_check_char(&upper[..15]) == Some(bytes[15])
}

fn cf_check_char(first15: &str) -> Option<u8> {
    let sum = first15
        .chars()
        .enumerate()
        .try_fold(0u32, |sum, (index, ch)| {
            cf_value(ch, index % 2 == 0).map(|value| sum + u32::from(value))
        })?;
    Some(b'A' + (sum % 26) as u8)
}

fn cf_value(ch: char, odd: bool) -> Option<u8> {
    let index = match ch {
        '0'..='9' => ch as usize - '0' as usize,
        'A'..='Z' => 10 + (ch as usize - 'A' as usize),
        _ => return None,
    };
    Some(if odd {
        CF_ODD_VALUES[index]
    } else {
        CF_EVEN_VALUES[index]
    })
}

fn vat_window_valid(window: &[&str]) -> bool {
    let mut joined = String::new();
    for text in window {
        joined.push_str(text);
    }
    vat_digits_valid(strip_it_prefix(&joined))
}

fn strip_it_prefix(text: &str) -> &str {
    if text
        .get(..2)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("it"))
    {
        &text[2..]
    } else {
        text
    }
}

fn vat_digits_valid(digits: &str) -> bool {
    if digits.len() != 11 || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return false;
    }
    let values: Vec<u32> = digits.chars().map(|ch| ch as u32 - '0' as u32).collect();
    if values.iter().all(|&value| value == 0) {
        return false;
    }
    let sum: u32 = values[..10]
        .iter()
        .enumerate()
        .map(|(index, &digit)| {
            if index % 2 == 0 {
                digit
            } else {
                let doubled = digit * 2;
                if doubled > 9 {
                    doubled - 9
                } else {
                    doubled
                }
            }
        })
        .sum();
    (10 - sum % 10) % 10 == values[10]
}

fn phone_window_valid(window: &[&str]) -> bool {
    let mut digits = String::new();
    let mut leading_plus = false;
    for (word_index, text) in window.iter().enumerate() {
        for (char_index, ch) in text.chars().enumerate() {
            match ch {
                '+' if word_index == 0 && char_index == 0 => leading_plus = true,
                '+' => return false,
                '.' | '-' | '(' | ')' => {}
                _ if ch.is_ascii_digit() => digits.push(ch),
                _ => return false,
            }
        }
    }
    let length = digits.len();
    if leading_plus {
        return (8..=14).contains(&length);
    }
    if digits.starts_with("00") {
        return (10..=15).contains(&length);
    }
    match digits.as_bytes().first() {
        Some(b'3') => (9..=10).contains(&length),
        Some(b'0') => (7..=11).contains(&length),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_iban_email_and_vat_regions() {
        let ocr = OcrBoxes {
            width: 1000,
            height: 200,
            lines: vec![OcrLine {
                words: vec![
                    OcrWord {
                        text: "IT60".into(),
                        bbox: [0.1, 0.1, 0.1, 0.1],
                    },
                    OcrWord {
                        text: "X0542811101000000123456".into(),
                        bbox: [0.22, 0.1, 0.3, 0.1],
                    },
                    OcrWord {
                        text: "test@example.org".into(),
                        bbox: [0.6, 0.1, 0.2, 0.1],
                    },
                ],
            }],
        };
        let regions = find_sensitive(&ocr);
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].kind, SensitiveKind::Iban);
        assert_eq!(regions[1].kind, SensitiveKind::Email);
    }
}
