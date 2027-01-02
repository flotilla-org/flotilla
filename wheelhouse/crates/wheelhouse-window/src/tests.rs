use rigging_window::Key;

use crate::convert::key;

#[test]
fn a_menu_key_is_the_one_its_character_stands_for() {
    assert_eq!(key(0), None);
    for (character, is) in [('q', Key::Char('q')), ('\u{8}', Key::Backspace), ('\u{f704}', Key::F(1)), ('\u{f71b}', Key::F(24))] {
        assert_eq!(key(character.into()), Some(is));
    }
}
