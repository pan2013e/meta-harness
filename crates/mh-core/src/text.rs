/// Treat sentence punctuation inside paths and version numbers as ordinary text.
pub fn first_sentence(text: &str) -> &str {
    let text = text.trim();
    for (index, character) in text.char_indices() {
        if matches!(character, '.' | '?' | '!') {
            let end = index + character.len_utf8();
            if text[end..].starts_with(char::is_whitespace) {
                return &text[..end];
            }
        }
    }
    text
}
