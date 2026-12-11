//! Text processing pipeline for transcription improvement.
//!
//! Applied after Whisper transcription, before Ollama (if enabled).
//! Inspired by Handy's approach: custom words + filler removal + stutter collapse.

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// Whisper's decoder accepts at most 224 prompt tokens (`n_text_ctx / 2`);
/// whisper.cpp silently drops the *start* of a longer prompt.
const WHISPER_PROMPT_TOKEN_BUDGET: usize = 224;

/// Conservative token count for Whisper's BPE: one token per two UTF-8 bytes,
/// rounded up. Real BPE averages 3-4 bytes per token on French/English text and
/// an accented letter is 2 bytes, so this overestimates and keeps the prompt
/// under budget without needing the tokenizer.
fn estimated_tokens(text: &str) -> usize {
    text.len().div_ceil(2)
}

fn prompt_prefix(language: &str) -> &'static str {
    match language {
        "fr" => "Vocabulaire:",
        "de" => "Wortschatz:",
        "es" => "Vocabulario:",
        _ => "Vocabulary:",
    }
}

/// How many custom words, from the start of the list, fit in the Whisper
/// prompt. Words past this count are not prompted and still need the fuzzy
/// correction after transcription.
pub fn prompted_word_count(custom_words: &[String], language: &str) -> usize {
    let mut used = estimated_tokens(prompt_prefix(language));
    for (index, word) in custom_words.iter().enumerate() {
        // +1 for the ", " separator.
        let cost = estimated_tokens(word) + 1;
        if used + cost > WHISPER_PROMPT_TOKEN_BUDGET {
            return index;
        }
        used += cost;
    }
    custom_words.len()
}

/// Build a Whisper initial_prompt from custom words to bias recognition.
/// The prompt tells Whisper "these words are likely to appear" which
/// significantly improves recognition of names, technical terms, etc.
/// Only the words that fit the 224-token budget are included, whole.
pub fn build_initial_prompt(custom_words: &[String], language: &str) -> String {
    let words = &custom_words[..prompted_word_count(custom_words, language)];
    if words.is_empty() {
        return String::new();
    }
    format!("{} {}", prompt_prefix(language), words.join(", "))
}

/// Whether `text` is the custom words read back instead of a transcript. A
/// model that takes them as a prompt can answer audio with no speech in it by
/// repeating the list, or the end of it, in order. Ported from Handy.
pub fn echoes_vocabulary(text: &str, vocabulary: &[String]) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .map(str::to_lowercase)
            .collect()
    };
    let said = words(text);
    // Walk the text once, finding the custom words in the order of the list.
    let (mut at, mut found, mut covered) = (0, 0, 0);
    for term in vocabulary.iter().map(|term| words(term)) {
        if term.is_empty() {
            continue;
        }
        if let Some(offset) = said[at..].windows(term.len()).position(|w| w == term) {
            at += offset + term.len();
            found += 1;
            covered += term.len();
        }
    }
    // A sentence that uses a few custom words is speech. Three or more of
    // them in list order, with next to nothing else, is the list.
    found >= 3 && covered * 4 >= said.len() * 3
}

/// Known Whisper hallucinations — phrases the model has memorised from its
/// training set (subtitle corpora, YouTube captions, etc.) that it emits on
/// silence or ambiguous audio. Matched case-insensitively; removed from the
/// output before any other processing so they never reach the user.
const HALLUCINATED_PHRASES: &[&str] = &[
    // — French —
    "sous-titrage société radio-canada",
    "sous-titres réalisés par la communauté d'amara.org",
    "sous-titres réalisés par la communauté d'amara",
    "sous-titres réalisés para la communauté d'amara.org",
    "sous-titres faits par la communauté d'amara.org",
    "sous-titrage st' 501",
    "sous-titrage fr 2021",
    "sous-titrage mfp",
    "sous-titres par soustitreur.com",
    "sous-titres par jér",
    "merci d'avoir regardé cette vidéo",
    "merci d'avoir regardé la vidéo",
    "merci d'avoir regardé",
    "abonnez-vous à la chaîne",
    "n'oubliez pas de vous abonner",
    "cliquez sur la cloche",
    "à la prochaine",
    // — English —
    "thanks for watching",
    "thanks for watching!",
    "thank you for watching",
    "please subscribe to my channel",
    "please like and subscribe",
    "like and subscribe",
    "don't forget to subscribe",
    "see you in the next video",
    "see you next time",
    "subtitles by the amara.org community",
    "captions by the amara.org community",
    // — Spanish —
    "subtítulos realizados por la comunidad de amara.org",
    "gracias por ver el video",
    "suscríbete al canal",
    // — German —
    "untertitelung des zdf für funk",
    "untertitel der amara.org-community",
    "vielen dank fürs zuschauen",
    "danke fürs zuschauen",
    // — Italian —
    "sottotitoli e revisione a cura di qtss",
    "sottotitoli creati dalla comunità amara.org",
    "grazie per l'attenzione",
    "grazie per aver guardato il video",
    // — Portuguese —
    "legendas pela comunidade amara.org",
    "obrigado por assistir",
    // — Dutch —
    "ondertiteld door de amara.org gemeenschap",
];

/// Full text processing pipeline.
/// Order: hallucination strip → filler removal → stutter collapse → custom words → whitespace normalization.
///
/// `custom_words` are the words still to fuzzy-correct: callers leave out the
/// ones Whisper already received in its prompt. `language` is the dictation
/// language ("auto" when unknown) and selects the filler list.
pub fn process_transcription(
    text: &str,
    custom_words: &[String],
    language: &str,
    threshold: f32,
    filler_removal: bool,
    stutter_collapse: bool,
) -> String {
    if text.is_empty() {
        return String::new();
    }

    let mut result = strip_hallucinated_phrases(text);

    if filler_removal {
        result = remove_filler_words(&result, language);
    }

    if stutter_collapse {
        result = collapse_stutters(&result);
    }

    if !custom_words.is_empty() {
        result = apply_custom_words(&result, custom_words, threshold);
    }

    // Final whitespace normalization
    normalize_whitespace(&result)
}

/// Remove any occurrence of a known hallucinated phrase (case-insensitive).
///
/// Whisper hallucinations are usually appended verbatim at sentence boundaries,
/// so a simple substring match is enough. We don't touch partial matches —
/// each phrase is anchored on its full form.
fn strip_hallucinated_phrases(text: &str) -> String {
    let mut out = text.to_string();
    // Repeat-pass: the model sometimes emits the same phrase twice in a row.
    loop {
        let lower = out.to_lowercase();
        let mut removed_any = false;
        for phrase in HALLUCINATED_PHRASES {
            if let Some(idx) = lower.find(phrase) {
                let end = idx + phrase.len();
                let mut next = String::with_capacity(out.len() - phrase.len());
                next.push_str(&out[..idx]);
                next.push_str(&out[end..]);
                out = next;
                removed_any = true;
                break;
            }
        }
        if !removed_any {
            break;
        }
    }
    out
}

/// Filler tokens that are not words in any language KaraokeTyper dictates in,
/// so removing them is safe whatever the language. Anything that is a real word
/// somewhere ("ben", "bah", "hein", "ah", "oh", "eh" in French, "um" in German
/// and Portuguese, "mm" for millimetres, English "like") is left out.
const UNIVERSAL_FILLER_WORDS: &[&str] = &[
    "euh", "heu", "uh", "uhh", "uhm", "umm", "ehm", "ahm", "hmm", "hm", "mmm",
];

/// Fillers that are only safe to remove when the text is known to be in
/// `language`, because the same token is a real word elsewhere.
fn language_filler_words(language: &str) -> &'static [&'static str] {
    let base = language.split(['-', '_']).next().unwrap_or(language);
    match base.to_ascii_lowercase().as_str() {
        "en" => &["um", "ah", "eh"],
        "de" => &["äh", "ähm"],
        // French interjections ("ben", "bah", "hein", "ah", "oh") are words the
        // speaker means to type; only the universal tier applies.
        _ => &[],
    }
}

/// Remove filler words for the dictation `language` ("auto" → universal tier only).
/// Preserves punctuation attached to surrounding words.
fn remove_filler_words(text: &str, language: &str) -> String {
    let gated = language_filler_words(language);
    text.split_whitespace()
        .filter(|word| {
            let clean = word
                .trim_matches(|c: char| !c.is_alphanumeric())
                .to_lowercase();
            !UNIVERSAL_FILLER_WORDS.contains(&clean.as_str()) && !gated.contains(&clean.as_str())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Collapse stutters: 3+ consecutive repetitions of short words (1-2 chars)
/// become a single instance. E.g., "je je je veux" → "je veux"
fn collapse_stutters(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    if words.len() < 3 {
        return text.to_string();
    }

    let mut result: Vec<&str> = Vec::with_capacity(words.len());
    let mut i = 0;

    while i < words.len() {
        let word = words[i];
        let word_lower = word.to_lowercase();

        // Only collapse very short words (1-2 chars) — longer repeats may be intentional.
        // Character count (not byte len) so accented words like "ça"/"où" count as 2.
        if word_lower.chars().count() <= 2 {
            let mut repeat_count = 1;
            while i + repeat_count < words.len()
                && words[i + repeat_count].to_lowercase() == word_lower
            {
                repeat_count += 1;
            }

            if repeat_count >= 3 {
                // Stutter detected: keep only one instance
                result.push(word);
                i += repeat_count;
                continue;
            }
        }

        result.push(word);
        i += 1;
    }

    result.join(" ")
}

/// Comparison key: accents stripped (NFD, combining marks removed), lowercase,
/// letters and digits only. "Café" and "cafe" share the key "cafe".
fn match_key(text: &str) -> String {
    text.nfd()
        .filter(|c| !is_combining_mark(*c) && c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Score of `candidate` against `key`: Levenshtein distance over the longer
/// length, on accent-free keys (0.0 = identical, 1.0 = nothing in common).
/// Same scale as Handy and Parler, so their 0.18 default means the same here.
///
/// No phonetic boost: the Soundex boost this replaced encodes English letter
/// sounds (it misses French homophones such as "au"/"o", "é"/"er" and merges
/// unrelated words), so it biased matches against French speech. Accent
/// folding covers the main French failure (a missing or wrong accent).
fn match_score(candidate: &str, key: &str) -> Option<f32> {
    let candidate_len = candidate.chars().count();
    let key_len = key.chars().count();
    let max_len = candidate_len.max(key_len);
    // Short tokens (articles, prepositions) are never corrected, and long
    // runs are not names.
    if candidate_len <= 2 || candidate_len > 50 {
        return None;
    }
    // At most 25% length difference (at least 2 chars), so an n-gram cannot
    // swallow a much shorter custom word.
    let max_diff = (max_len as f32 * 0.25).max(2.0);
    if candidate_len.abs_diff(key_len) as f32 > max_diff {
        return None;
    }
    Some(strsim::levenshtein(candidate, key) as f32 / max_len as f32)
}

/// Apply custom word corrections using fuzzy matching on n-grams of 1 to 3
/// words (so "claud code" can become "Claude Code"). At each position the
/// closest n-gram wins; an n-gram never spans punctuation. Ported from Handy.
fn apply_custom_words(text: &str, custom_words: &[String], threshold: f32) -> String {
    let keys: Vec<(&str, String)> = custom_words
        .iter()
        .map(|cw| (cw.as_str(), match_key(cw)))
        .filter(|(_, key)| !key.is_empty())
        .collect();
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut result: Vec<String> = Vec::with_capacity(words.len());
    let mut i = 0;

    while i < words.len() {
        let mut best: Option<(usize, &str, f32)> = None;
        // Longest first, so on a tie the whole term wins over its first word.
        for n in (1..=3).rev() {
            if i + n > words.len() {
                continue;
            }
            let ngram = &words[i..i + n];
            // Inner word boundaries must be bare: "Charge B, che" stops at "B,".
            let crosses_punctuation = ngram[..n - 1]
                .iter()
                .any(|w| !split_punctuation(w).2.is_empty())
                || ngram[1..]
                    .iter()
                    .any(|w| !split_punctuation(w).0.is_empty());
            if crosses_punctuation {
                continue;
            }
            let candidate: String = ngram.iter().map(|w| match_key(w)).collect();
            for (original, key) in &keys {
                let Some(score) = match_score(&candidate, key) else {
                    continue;
                };
                if score < threshold && best.is_none_or(|(_, _, b)| score < b) {
                    best = Some((n, original, score));
                }
            }
        }

        match best {
            Some((n, replacement, _)) => {
                let (prefix, first_core, _) = split_punctuation(words[i]);
                let (_, _, suffix) = split_punctuation(words[i + n - 1]);
                let corrected = match_case_pattern(first_core, replacement);
                result.push(format!("{prefix}{corrected}{suffix}"));
                i += n;
            }
            None => {
                result.push(words[i].to_string());
                i += 1;
            }
        }
    }

    result.join(" ")
}

/// Split a word into (leading punctuation, core word, trailing punctuation).
/// Anything not a letter or digit at either end is punctuation, including
/// French guillemets.
fn split_punctuation(word: &str) -> (&str, &str, &str) {
    let Some(start) = word
        .char_indices()
        .find(|(_, c)| c.is_alphanumeric())
        .map(|(i, _)| i)
    else {
        return (word, "", "");
    };
    let end = word
        .char_indices()
        .rev()
        .find(|(_, c)| c.is_alphanumeric())
        .map_or(word.len(), |(i, c)| i + c.len_utf8());
    (&word[..start], &word[start..end], &word[end..])
}

/// Match the case pattern of the original word onto the replacement.
fn match_case_pattern(original: &str, replacement: &str) -> String {
    // ALL CAPS only when there is at least one cased letter and every cased
    // letter is uppercase. Testing `chars().all(is_uppercase)` was wrong: it is
    // vacuously true for "" and false as soon as a digit/apostrophe appears.
    let has_upper_cased = {
        let mut saw_cased = false;
        let mut all_upper = true;
        for c in original.chars().filter(|c| c.is_alphabetic()) {
            saw_cased = true;
            if !c.is_uppercase() {
                all_upper = false;
                break;
            }
        }
        saw_cased && all_upper
    };
    if has_upper_cased {
        // ALL CAPS
        replacement.to_uppercase()
    } else if original.starts_with(|c: char| c.is_uppercase()) {
        // Title Case
        let mut chars = replacement.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().to_string() + chars.as_str(),
            None => String::new(),
        }
    } else {
        // lowercase
        replacement.to_string()
    }
}

/// Normalize whitespace: collapse multiple spaces, trim.
fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    // --- Filler removal ---

    #[test]
    fn test_remove_filler_words_french() {
        let result = remove_filler_words("euh je veux euh installer ça", "fr");
        assert_eq!(result, "je veux installer ça");
    }

    #[test]
    fn test_remove_filler_words_english() {
        let result = remove_filler_words("um I want to uh install that", "en");
        assert_eq!(result, "I want to install that");
    }

    #[test]
    fn test_remove_filler_preserves_real_words() {
        let result = remove_filler_words("le chat mange la souris", "fr");
        assert_eq!(result, "le chat mange la souris");
    }

    #[test]
    fn test_remove_filler_empty() {
        assert_eq!(remove_filler_words("", "fr"), "");
        assert_eq!(remove_filler_words("euh", "fr"), "");
    }

    // --- Stutter collapse ---

    #[test]
    fn test_collapse_stutters_basic() {
        let result = collapse_stutters("je je je veux partir");
        assert_eq!(result, "je veux partir");
    }

    #[test]
    fn test_collapse_stutters_no_stutter() {
        let result = collapse_stutters("je veux partir maintenant");
        assert_eq!(result, "je veux partir maintenant");
    }

    #[test]
    fn test_collapse_stutters_double_not_collapsed() {
        // Only 3+ repetitions are collapsed, not 2
        let result = collapse_stutters("je je veux partir");
        assert_eq!(result, "je je veux partir");
    }

    #[test]
    fn test_collapse_stutters_long_word_not_collapsed() {
        // Words longer than 3 chars are never collapsed (likely intentional repetition)
        let result = collapse_stutters("oui oui oui bien sûr");
        assert_eq!(result, "oui oui oui bien sûr");
    }

    // --- Custom words ---

    #[test]
    fn test_apply_custom_words_exact_match() {
        // Exact match → custom word replaces with its canonical casing
        let custom = vec!["Claude".to_string()];
        let result = apply_custom_words("claude est un modèle", &custom, 0.3);
        assert_eq!(result, "Claude est un modèle");
    }

    #[test]
    fn test_apply_custom_words_fuzzy_match() {
        let custom = vec!["Whisper".to_string()];
        let result = apply_custom_words("le moteur Wisper est rapide", &custom, 0.3);
        assert_eq!(result, "le moteur Whisper est rapide");
    }

    #[test]
    fn test_apply_custom_words_preserves_punctuation() {
        let custom = vec!["KaraokeTyper".to_string()];
        let result = apply_custom_words("j'utilise KaraokeTypr.", &custom, 0.3);
        assert_eq!(result, "j'utilise KaraokeTyper.");
    }

    #[test]
    fn test_apply_custom_words_no_match_when_too_different() {
        let custom = vec!["Whisper".to_string()];
        let result = apply_custom_words("le chat mange", &custom, 0.3);
        assert_eq!(result, "le chat mange");
    }

    #[test]
    fn test_apply_custom_words_case_preservation() {
        let custom = vec!["xdotool".to_string()];
        let result = apply_custom_words("EXDOTOAL est installé", &custom, 0.4);
        assert_eq!(result, "XDOTOOL est installé");
    }

    // --- Split punctuation ---

    #[test]
    fn test_split_punctuation_basic() {
        assert_eq!(split_punctuation("hello"), ("", "hello", ""));
        assert_eq!(split_punctuation("hello."), ("", "hello", "."));
        assert_eq!(split_punctuation("(hello)"), ("(", "hello", ")"));
        assert_eq!(split_punctuation("\"hello\","), ("\"", "hello", "\","));
    }

    // --- Case pattern ---

    #[test]
    fn test_match_case_pattern() {
        assert_eq!(match_case_pattern("Hello", "world"), "World");
        assert_eq!(match_case_pattern("HELLO", "world"), "WORLD");
        assert_eq!(match_case_pattern("hello", "World"), "World");
    }

    // --- Initial prompt ---

    #[test]
    fn test_build_initial_prompt_french() {
        let words = vec!["Claude".to_string(), "Tauri".to_string()];
        let prompt = build_initial_prompt(&words, "fr");
        assert_eq!(prompt, "Vocabulaire: Claude, Tauri");
    }

    #[test]
    fn test_build_initial_prompt_empty() {
        let prompt = build_initial_prompt(&[], "fr");
        assert_eq!(prompt, "");
    }

    // --- Full pipeline ---

    #[test]
    fn test_process_transcription_full_pipeline() {
        let custom = vec!["Whisper".to_string()];
        let result = process_transcription(
            "euh je je je veux installer Wisper",
            &custom,
            "fr",
            0.3,
            true, // filler removal
            true, // stutter collapse
        );
        assert_eq!(result, "je veux installer Whisper");
    }

    #[test]
    fn test_process_transcription_empty() {
        let result = process_transcription("", &[], "fr", 0.3, true, true);
        assert_eq!(result, "");
    }

    #[test]
    fn strips_radio_canada_hallucination_even_with_processing_disabled() {
        let result = process_transcription(
            "vérifie la config. Sous-titrage Société Radio-Canada",
            &[],
            "fr",
            0.3,
            false,
            false,
        );
        assert_eq!(result, "vérifie la config.");
    }

    #[test]
    fn strips_repeated_hallucinations() {
        let result = process_transcription(
            "Bonjour. Sous-titrage Société Radio-Canada Sous-titrage Société Radio-Canada",
            &[],
            "fr",
            0.3,
            false,
            false,
        );
        assert_eq!(result, "Bonjour.");
    }

    #[test]
    fn strips_amara_hallucination() {
        let result = process_transcription(
            "Merci. Sous-titres réalisés par la communauté d'Amara.org",
            &[],
            "fr",
            0.3,
            false,
            false,
        );
        assert_eq!(result, "Merci.");
    }

    #[test]
    fn test_process_transcription_no_processing() {
        let result = process_transcription(
            "bonjour le monde",
            &[],
            "fr",
            0.3,
            false, // no filler removal
            false, // no stutter collapse
        );
        assert_eq!(result, "bonjour le monde");
    }

    // --- Regression tests for the audit fixes (Unicode + case) ---

    #[test]
    fn test_apply_custom_words_accented_exact_match() {
        // Accented custom word, exact (case-insensitive) match → canonical casing.
        let custom = vec!["Élodie".to_string()];
        let result = apply_custom_words("élodie arrive demain", &custom, 0.3);
        assert_eq!(result, "Élodie arrive demain");
    }

    #[test]
    fn test_apply_custom_words_accented_fuzzy_match() {
        // Char-count length filter must let an accented custom word fuzzy-match a
        // non-accented typo (byte-length filtering would mis-measure it).
        let custom = vec!["Café".to_string()];
        let result = apply_custom_words("un cafe noir", &custom, 0.3);
        assert_eq!(result, "un Café noir");
    }

    #[test]
    fn test_collapse_stutters_accented_short_word() {
        // "ça" is 2 chars (3 bytes) — char-count threshold must collapse it.
        let result = collapse_stutters("ça ça ça va bien");
        assert_eq!(result, "ça va bien");
    }

    #[test]
    fn test_match_case_pattern_all_caps_with_non_cased_chars() {
        // All-caps detection must ignore non-cased chars (digits) instead of
        // falsely demoting "ABC123" to Title case.
        assert_eq!(match_case_pattern("ABC123", "hello"), "HELLO");
        // No cased letters at all → treated as lowercase (replacement unchanged).
        assert_eq!(match_case_pattern("123", "hello"), "hello");
    }

    // --- Accent-insensitive matching ---

    #[test]
    fn match_key_strips_accents_case_and_punctuation() {
        assert_eq!(match_key("Café"), "cafe");
        assert_eq!(match_key("Élodie,"), "elodie");
        assert_eq!(match_key("«Noël»"), "noel");
    }

    #[test]
    fn unaccented_word_matches_accented_custom_word() {
        let custom = vec!["café".to_string()];
        assert_eq!(
            apply_custom_words("un cafe noir", &custom, 0.18),
            "un café noir"
        );
        let custom = vec!["Hélène".to_string()];
        assert_eq!(
            apply_custom_words("j'appelle helene demain", &custom, 0.18),
            "j'appelle Hélène demain"
        );
    }

    // --- N-grams ---

    #[test]
    fn multi_word_custom_term_matches_an_ngram() {
        let custom = vec!["Claude Code".to_string()];
        assert_eq!(
            apply_custom_words("lance claud code maintenant", &custom, 0.18),
            "lance Claude Code maintenant"
        );
    }

    #[test]
    fn ngram_keeps_outer_punctuation() {
        let custom = vec!["Claude Code".to_string()];
        assert_eq!(
            apply_custom_words("ouvre (claude code).", &custom, 0.18),
            "ouvre (Claude Code)."
        );
    }

    #[test]
    fn ngram_never_spans_punctuation() {
        let custom = vec!["Claude Code".to_string()];
        assert_eq!(
            apply_custom_words("j'ai dit claude, code", &custom, 0.18),
            "j'ai dit claude, code"
        );
    }

    #[test]
    fn whole_term_wins_a_tie_with_its_first_word() {
        let custom = vec!["Claude".to_string(), "Claude Code".to_string()];
        assert_eq!(
            apply_custom_words("claude code marche", &custom, 0.18),
            "Claude Code marche"
        );
    }

    // --- Threshold ---

    #[test]
    fn threshold_bounds_the_edit_distance() {
        let custom = vec!["Whisper".to_string()];
        // "wisper" is 1 edit over 7 chars (0.14).
        assert_eq!(apply_custom_words("wisper", &custom, 0.18), "Whisper");
        assert_eq!(apply_custom_words("wisper", &custom, 0.1), "wisper");
        // "cloud" vs "Claude" is 2 edits over 6 (0.33): too far at the default.
        let custom = vec!["Claude".to_string()];
        assert_eq!(apply_custom_words("cloud", &custom, 0.18), "cloud");
    }

    #[test]
    fn zero_threshold_disables_replacement() {
        let custom = vec!["Claude".to_string()];
        assert_eq!(apply_custom_words("claude", &custom, 0.0), "claude");
    }

    // --- Language-tied fillers ---

    #[test]
    fn french_interjections_are_kept() {
        assert_eq!(
            remove_filler_words("ben oui, bah non, hein ? ah oh eh", "fr"),
            "ben oui, bah non, hein ? ah oh eh"
        );
        assert_eq!(
            remove_filler_words("ça ressemble à like", "fr"),
            "ça ressemble à like"
        );
    }

    #[test]
    fn universal_fillers_are_removed_in_any_language() {
        assert_eq!(remove_filler_words("euh, bon hmm mmm", "fr"), "bon");
        assert_eq!(remove_filler_words("euh bonjour hmm", "auto"), "bonjour");
    }

    #[test]
    fn gated_fillers_need_the_language() {
        assert_eq!(remove_filler_words("um yes", "en"), "yes");
        // German "um" means "at/around".
        assert_eq!(remove_filler_words("um acht Uhr", "de"), "um acht Uhr");
        assert_eq!(remove_filler_words("um yes", "auto"), "um yes");
        assert_eq!(remove_filler_words("äh ja", "de-DE"), "ja");
    }

    // --- Prompt budget ---

    #[test]
    fn short_vocabulary_is_prompted_whole() {
        let words = vec!["Claude".to_string(), "Tauri".to_string()];
        assert_eq!(prompted_word_count(&words, "fr"), 2);
    }

    #[test]
    fn long_vocabulary_is_truncated_to_the_token_budget() {
        let words: Vec<String> = (0..200).map(|i| format!("Mot{i:03}accentué")).collect();
        let count = prompted_word_count(&words, "fr");
        assert!(count > 0 && count < words.len());
        let prompt = build_initial_prompt(&words, "fr");
        assert!(estimated_tokens(&prompt) <= WHISPER_PROMPT_TOKEN_BUDGET);
        // Whole words only, cut at the end of the list.
        assert!(prompt.ends_with(&words[count - 1]));
        assert!(!prompt.contains(&words[count]));
    }

    #[test]
    fn oversized_first_word_yields_no_prompt() {
        let words = vec!["x".repeat(1000)];
        assert_eq!(prompted_word_count(&words, "fr"), 0);
        assert_eq!(build_initial_prompt(&words, "fr"), "");
    }

    // --- Vocabulary echo ---

    #[test]
    fn transcript_that_reads_back_the_list_is_an_echo() {
        let vocab = vec![
            "Claude".to_string(),
            "Tauri".to_string(),
            "Whisper".to_string(),
        ];
        assert!(echoes_vocabulary("Claude, Tauri, Whisper.", &vocab));
        assert!(echoes_vocabulary(
            "Vocabulaire: Claude, Tauri, Whisper",
            &vocab
        ));
    }

    #[test]
    fn sentence_using_custom_words_is_not_an_echo() {
        let vocab = vec![
            "Claude".to_string(),
            "Tauri".to_string(),
            "Whisper".to_string(),
        ];
        assert!(!echoes_vocabulary(
            "j'utilise Claude avec Tauri et Whisper pour dicter mon texte",
            &vocab
        ));
        assert!(!echoes_vocabulary("Claude, Tauri", &vocab));
    }
}
