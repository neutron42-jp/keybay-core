use crate::state::TranslitTarget;

/// Converts Japanese reading text (or saved ASCII typed keys) to the requested
/// character form for F6..F10 transliteration.
pub fn transliterate_text(
    source_hiragana: &str,
    source_ascii: Option<&str>,
    target: TranslitTarget,
) -> String {
    match target {
        TranslitTarget::Hiragana => to_hiragana(source_hiragana),
        TranslitTarget::Katakana => to_katakana(source_hiragana),
        TranslitTarget::HalfKatakana => to_halfwidth_katakana(&to_katakana(source_hiragana)),
        TranslitTarget::FullAlpha => {
            let base = source_ascii.unwrap_or(source_hiragana);
            to_fullwidth_ascii(base)
        }
        TranslitTarget::HalfAlpha => {
            let base = source_ascii.unwrap_or(source_hiragana);
            to_halfwidth_ascii(base)
        }
    }
}

pub fn to_hiragana(input: &str) -> String {
    let katakana_norm = halfwidth_to_fullwidth_katakana(input);
    katakana_norm
        .chars()
        .map(|c| {
            let u = c as u32;
            if (0x30A1..=0x30F6).contains(&u) {
                char::from_u32(u - 0x60).unwrap_or(c)
            } else {
                to_halfwidth_ascii_char(c)
            }
        })
        .collect()
}

pub fn to_katakana(input: &str) -> String {
    let half_fixed = halfwidth_to_fullwidth_katakana(input);
    half_fixed
        .chars()
        .map(|c| {
            let u = c as u32;
            if (0x3041..=0x3096).contains(&u) {
                char::from_u32(u + 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

pub fn to_fullwidth_ascii(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if c == ' ' {
                '\u{3000}'
            } else if ('!'..='~').contains(&c) {
                char::from_u32((c as u32) - 0x21 + 0xFF01).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

pub fn to_halfwidth_ascii(input: &str) -> String {
    input.chars().map(to_halfwidth_ascii_char).collect()
}

fn to_halfwidth_ascii_char(c: char) -> char {
    if c == '\u{3000}' {
        ' '
    } else if ('\u{FF01}'..='\u{FF5E}').contains(&c) {
        char::from_u32((c as u32) - 0xFF01 + 0x21).unwrap_or(c)
    } else {
        c
    }
}

fn to_halfwidth_katakana(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        let s: &'static str = match c {
            'ァ' => "ｧ",
            'ア' => "ｱ",
            'ィ' => "ｨ",
            'イ' => "ｲ",
            'ゥ' => "ｩ",
            'ウ' => "ｳ",
            'ェ' => "ｪ",
            'エ' => "ｴ",
            'ォ' => "ｫ",
            'オ' => "ｵ",
            'カ' => "ｶ",
            'ガ' => "ｶﾞ",
            'キ' => "ｷ",
            'ギ' => "ｷﾞ",
            'ク' => "ｸ",
            'グ' => "ｸﾞ",
            'ケ' => "ｹ",
            'ゲ' => "ｹﾞ",
            'コ' => "ｺ",
            'ゴ' => "ｺﾞ",
            'サ' => "ｻ",
            'ザ' => "ｻﾞ",
            'シ' => "ｼ",
            'ジ' => "ｼﾞ",
            'ス' => "ｽ",
            'ズ' => "ｽﾞ",
            'セ' => "ｾ",
            'ゼ' => "ｾﾞ",
            'ソ' => "ｿ",
            'ゾ' => "ｿﾞ",
            'タ' => "ﾀ",
            'ダ' => "ﾀﾞ",
            'チ' => "ﾁ",
            'ヂ' => "ﾁﾞ",
            'ッ' => "ｯ",
            'ツ' => "ﾂ",
            'ヅ' => "ﾂﾞ",
            'テ' => "ﾃ",
            'デ' => "ﾃﾞ",
            'ト' => "ﾄ",
            'ド' => "ﾄﾞ",
            'ナ' => "ﾅ",
            'ニ' => "ﾆ",
            'ヌ' => "ﾇ",
            'ネ' => "ﾈ",
            'ノ' => "ﾉ",
            'ハ' => "ﾊ",
            'バ' => "ﾊﾞ",
            'パ' => "ﾊﾟ",
            'ヒ' => "ﾋ",
            'ビ' => "ﾋﾞ",
            'ピ' => "ﾋﾟ",
            'フ' => "ﾌ",
            'ブ' => "ﾌﾞ",
            'プ' => "ﾌﾟ",
            'ヘ' => "ﾍ",
            'ベ' => "ﾍﾞ",
            'ペ' => "ﾍﾟ",
            'ホ' => "ﾎ",
            'ボ' => "ﾎﾞ",
            'ポ' => "ﾎﾟ",
            'マ' => "ﾏ",
            'ミ' => "ﾐ",
            'ム' => "ﾑ",
            'メ' => "ﾒ",
            'モ' => "ﾓ",
            'ャ' => "ｬ",
            'ヤ' => "ﾔ",
            'ュ' => "ｭ",
            'ユ' => "ﾕ",
            'ョ' => "ｮ",
            'ヨ' => "ﾖ",
            'ラ' => "ﾗ",
            'リ' => "ﾘ",
            'ル' => "ﾙ",
            'レ' => "ﾚ",
            'ロ' => "ﾛ",
            'ワ' => "ﾜ",
            'ヲ' => "ｦ",
            'ン' => "ﾝ",
            'ヴ' => "ｳﾞ",
            'ー' => "ｰ",
            '、' => "､",
            '。' => "｡",
            '「' => "｢",
            '」' => "｣",
            '・' => "･",
            _ => "",
        };
        if s.is_empty() {
            out.push(c);
        } else {
            out.push_str(s);
        }
    }
    out
}

fn halfwidth_to_fullwidth_katakana(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if let Some(n) = next
            && (n == 'ﾞ' || n == 'ﾟ')
            && let Some(voiced) = combine_halfwidth_voiced(c, n)
        {
            out.push(voiced);
            i += 2;
            continue;
        }
        out.push(match c {
            'ｧ' => 'ァ',
            'ｱ' => 'ア',
            'ｨ' => 'ィ',
            'ｲ' => 'イ',
            'ｩ' => 'ゥ',
            'ｳ' => 'ウ',
            'ｪ' => 'ェ',
            'ｴ' => 'エ',
            'ｫ' => 'ォ',
            'ｵ' => 'オ',
            'ｶ' => 'カ',
            'ｷ' => 'キ',
            'ｸ' => 'ク',
            'ｹ' => 'ケ',
            'ｺ' => 'コ',
            'ｻ' => 'サ',
            'ｼ' => 'シ',
            'ｽ' => 'ス',
            'ｾ' => 'セ',
            'ｿ' => 'ソ',
            'ﾀ' => 'タ',
            'ﾁ' => 'チ',
            'ｯ' => 'ッ',
            'ﾂ' => 'ツ',
            'ﾃ' => 'テ',
            'ﾄ' => 'ト',
            'ﾅ' => 'ナ',
            'ﾆ' => 'ニ',
            'ﾇ' => 'ヌ',
            'ﾈ' => 'ネ',
            'ﾉ' => 'ノ',
            'ﾊ' => 'ハ',
            'ﾋ' => 'ヒ',
            'ﾌ' => 'フ',
            'ﾍ' => 'ヘ',
            'ﾎ' => 'ホ',
            'ﾏ' => 'マ',
            'ﾐ' => 'ミ',
            'ﾑ' => 'ム',
            'ﾒ' => 'メ',
            'ﾓ' => 'モ',
            'ｬ' => 'ャ',
            'ﾔ' => 'ヤ',
            'ｭ' => 'ュ',
            'ﾕ' => 'ユ',
            'ｮ' => 'ョ',
            'ﾖ' => 'ヨ',
            'ﾗ' => 'ラ',
            'ﾘ' => 'リ',
            'ﾙ' => 'ル',
            'ﾚ' => 'レ',
            'ﾛ' => 'ロ',
            'ﾜ' => 'ワ',
            'ｦ' => 'ヲ',
            'ﾝ' => 'ン',
            'ｰ' => 'ー',
            '､' => '、',
            '｡' => '。',
            '｢' => '「',
            '｣' => '」',
            '･' => '・',
            other => other,
        });
        i += 1;
    }
    out
}

fn combine_halfwidth_voiced(base: char, mark: char) -> Option<char> {
    match (base, mark) {
        ('ｶ', 'ﾞ') => Some('ガ'),
        ('ｷ', 'ﾞ') => Some('ギ'),
        ('ｸ', 'ﾞ') => Some('グ'),
        ('ｹ', 'ﾞ') => Some('ゲ'),
        ('ｺ', 'ﾞ') => Some('ゴ'),
        ('ｻ', 'ﾞ') => Some('ザ'),
        ('ｼ', 'ﾞ') => Some('ジ'),
        ('ｽ', 'ﾞ') => Some('ズ'),
        ('ｾ', 'ﾞ') => Some('ゼ'),
        ('ｿ', 'ﾞ') => Some('ゾ'),
        ('ﾀ', 'ﾞ') => Some('ダ'),
        ('ﾁ', 'ﾞ') => Some('ヂ'),
        ('ﾂ', 'ﾞ') => Some('ヅ'),
        ('ﾃ', 'ﾞ') => Some('デ'),
        ('ﾄ', 'ﾞ') => Some('ド'),
        ('ﾊ', 'ﾞ') => Some('バ'),
        ('ﾋ', 'ﾞ') => Some('ビ'),
        ('ﾌ', 'ﾞ') => Some('ブ'),
        ('ﾍ', 'ﾞ') => Some('ベ'),
        ('ﾎ', 'ﾞ') => Some('ボ'),
        ('ｳ', 'ﾞ') => Some('ヴ'),
        ('ﾊ', 'ﾟ') => Some('パ'),
        ('ﾋ', 'ﾟ') => Some('ピ'),
        ('ﾌ', 'ﾟ') => Some('プ'),
        ('ﾍ', 'ﾟ') => Some('ペ'),
        ('ﾎ', 'ﾟ') => Some('ポ'),
        _ => None,
    }
}
