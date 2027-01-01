"""Wide characters, emoji and characters of several code points."""
import sys
import time

print("\x1b[2J\x1b[H\x1b[1m Wide\x1b[0m")
print(" 漢字かな交じり文   한국어 텍스트   中文字符宽度测试   ｆｕｌｌｗｉｄｔｈ")
print(" ┌────────┬────────┐\n │ 日本語 │ 中文   │\n │ 한국어 │ latin  │\n └────────┴────────┘")
print("\x1b[1m Emoji\x1b[0m")
print(" 😀 🎉 🚀 🐙 ✅ ❌ ⚡ 🔥   \x1b[44m 🌊 on blue \x1b[0m  \x1b[7m 🌙 inverse \x1b[0m")
print(" \x1b[?2027h👩‍💻 👨‍👩‍👧 🏳️‍🌈 👍🏽 🇳🇴 🇯🇵 ❤️ ☂️")
print("\x1b[1m Marks\x1b[0m")
print(" é (one)  é (two)  ñ ñ  Å  ǖ̃  a̐éö̲  ก็  नमस्ते")
print("\x1b[1m Scripts\x1b[0m")
print(" Ελληνικά  Кириллица  עברית  العربية  ไทย  ქართული  Հայերեն")
print("\x1b[1m Symbols\x1b[0m")
print(" → ⇒ ↦ ∀ ∃ ∑ ∫ √ ∞ ≠ ≤ ≥ ⊕ ⟨x⟩  ⏎ ⌘ ⌥ ⎋  ● ○ ◆ ◇ ▲ △ ★ ☆ ✓ ✗  ﬁ ﬂ  € £ ¥ ₿")
print("\x1b[4m 漢字 underlined\x1b[0m \x1b[9m取り消し\x1b[0m \x1b[1m太字\x1b[0m \x1b[3m斜体\x1b[0m")
sys.stdout.flush()
time.sleep(1.5)
