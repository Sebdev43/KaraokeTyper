//! Did an engine that cannot be told a language answer in the one the user chose?
//!
//! Parakeet detects the language itself and sometimes lands on English for speech
//! that was not. This compares function-word ("stopword") hits for English and the
//! pinned language: cheap, dependency-free, and reliable on exactly that failure,
//! because function words dominate any sentence.

/// Function words, ambiguous ones excluded per pair in `english_instead_of`.
const EN: &[&str] = &[
    "the", "and", "is", "are", "was", "were", "of", "to", "in", "that", "this", "it", "with",
    "for", "on", "you", "i", "we", "they", "have", "has", "be", "not", "but", "what", "which",
    "there", "their", "would", "should", "can", "will", "from", "at", "by", "an", "or", "so", "do",
    "does", "my", "your", "our", "if", "about", "just",
];
const FR: &[&str] = &[
    "le", "la", "les", "un", "une", "des", "du", "de", "et", "est", "sont", "que", "qui", "je",
    "tu", "il", "elle", "nous", "vous", "ils", "pas", "ne", "ce", "cette", "pour", "dans", "avec",
    "sur", "au", "aux", "mais", "ou", "donc", "on", "mon", "ma", "mes", "son", "sa", "ses", "très",
    "faire", "c'est", "j'ai", "fait", "être", "avoir", "plus", "aussi",
];
const ES: &[&str] = &[
    "el", "la", "los", "las", "un", "una", "y", "es", "son", "que", "de", "del", "en", "por",
    "para", "con", "no", "pero", "como", "yo", "tú", "él", "ella", "nosotros", "lo", "se", "su",
    "muy", "más", "está", "hay", "este", "esta",
];
const DE: &[&str] = &[
    "der", "die", "das", "und", "ist", "sind", "nicht", "ein", "eine", "ich", "du", "er", "sie",
    "wir", "ihr", "mit", "für", "auf", "zu", "von", "den", "dem", "des", "auch", "aber", "oder",
    "wie", "was", "dass", "es", "sehr", "noch",
];
const IT: &[&str] = &[
    "il", "lo", "la", "gli", "le", "un", "una", "e", "è", "sono", "che", "di", "del", "della",
    "per", "con", "non", "ma", "come", "io", "tu", "lui", "lei", "noi", "voi", "questo", "questa",
    "molto", "più", "anche",
];
const PT: &[&str] = &[
    "o", "a", "os", "as", "um", "uma", "e", "é", "são", "que", "de", "do", "da", "em", "para",
    "com", "não", "mas", "como", "eu", "ele", "ela", "nós", "isso", "este", "esta", "muito",
    "mais", "também", "está",
];
const NL: &[&str] = &[
    "de", "het", "een", "en", "is", "zijn", "niet", "ik", "jij", "hij", "zij", "wij", "met",
    "voor", "op", "van", "dat", "die", "maar", "ook", "wat", "heel", "nog", "er",
];

/// Fewer function words than this and the text is too short to judge.
const MIN_HITS: usize = 3;

fn stopwords(code: &str) -> Option<&'static [&'static str]> {
    Some(match code.trim().to_ascii_lowercase().as_str() {
        "fr" => FR,
        "es" => ES,
        "de" => DE,
        "it" => IT,
        "pt" => PT,
        "nl" => NL,
        _ => return None,
    })
}

/// True when `text` reads as English although `language` (a pinned, non-English
/// code) was asked for. Unknown languages and short texts are never flagged:
/// a wrong "mismatch" only costs a second pass, but there is no reason to pay it
/// on a guess.
#[must_use]
pub fn english_instead_of(language: &str, text: &str) -> bool {
    let Some(target) = stopwords(language) else {
        return false;
    };
    let (mut en, mut tg) = (0usize, 0usize);
    for word in text
        .split(|c: char| !(c.is_alphabetic() || c == '\''))
        .filter(|w| !w.is_empty())
    {
        let word = word.to_lowercase();
        let in_en = EN.contains(&word.as_str());
        let in_tg = target.contains(&word.as_str());
        // A word both languages use ("de", "in", "a") says nothing.
        match (in_en, in_tg) {
            (true, false) => en += 1,
            (false, true) => tg += 1,
            _ => {}
        }
    }
    en + tg >= MIN_HITS && en > tg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn french_speech_answered_in_english_is_flagged() {
        assert!(english_instead_of(
            "fr",
            "I think that we should send the report to the team before the meeting"
        ));
    }

    #[test]
    fn real_french_is_not_flagged() {
        assert!(!english_instead_of(
            "fr",
            "Je pense qu'il faut envoyer le rapport à l'équipe avant la réunion"
        ));
        // Anglicisms inside French stay French.
        assert!(!english_instead_of(
            "fr",
            "On a fait le meeting sur le cloud et c'est très bien"
        ));
    }

    /// The braided output from the original report: English dominates.
    #[test]
    fn braided_franglais_is_flagged() {
        assert!(english_instead_of(
            "fr",
            "In parallel to the recherche and the tutorial in the detail of the project"
        ));
    }

    #[test]
    fn other_pinned_languages_are_covered() {
        let en = "this is what we have to do with the code and it is not done";
        for code in ["es", "de", "it", "pt", "nl"] {
            assert!(english_instead_of(code, en), "{code}");
        }
        assert!(!english_instead_of(
            "es",
            "Creo que el informe está listo para la reunión"
        ));
        assert!(!english_instead_of(
            "de",
            "Ich denke, dass der Bericht für das Team fertig ist"
        ));
    }

    #[test]
    fn short_text_unknown_language_or_english_target_is_never_flagged() {
        assert!(!english_instead_of("fr", "OK"));
        assert!(!english_instead_of("fr", "the end"));
        assert!(!english_instead_of(
            "en",
            "the cat is on the mat and it is fine"
        ));
        assert!(!english_instead_of(
            "auto",
            "the cat is on the mat and it is fine"
        ));
        assert!(!english_instead_of(
            "ja",
            "the cat is on the mat and it is fine"
        ));
    }
}
