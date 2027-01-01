"""Every attribute, underline and cursor a terminal draws."""
import sys
import time

out = sys.stdout.write
ESC = "\x1b["

out(f"{ESC}2J{ESC}H")
names = {1: "bold", 2: "faint", 3: "italic", 7: "inverse", 8: "hidden", 9: "strike", 53: "overline"}
out("".join(f"{ESC}{code}m{name}{ESC}0m  " for code, name in names.items()))
out(f"{ESC}1;3mbold italic{ESC}0m  {ESC}3;4;9;53mall lines{ESC}0m\r\n\r\n")

for style, name in enumerate(["single", "double", "curly", "dotted", "dashed"], 1):
    out(f"{ESC}4:{style}m{name}{ESC}0m  ")
    out(f"{ESC}4:{style};58:2::255:95:95min red{ESC}0m  ")
    out(f"{ESC}4:{style};58:5:4min palette blue{ESC}0m  ")
    out(f"{ESC}2;4:{style}mfaint{ESC}0m  {ESC}7;4:{style}minverse{ESC}0m\r\n")

out("\r\n")
for base in (40, 100):
    out("".join(f"{ESC}{base + i}m {base + i:3} {ESC}0m" for i in range(8)))
    out("  " + "".join(f"{ESC}{base - 10 + i}m {base - 10 + i:3} {ESC}0m" for i in range(8)) + "\r\n")
for row in range(4):
    out("".join(f"{ESC}48;5;{16 + row * 54 + i}m {ESC}0m" for i in range(54)) + "\r\n")
out("".join(f"{ESC}48;2;{255 - i * 3};{abs(128 - i * 3)};{i * 3}m {ESC}0m" for i in range(85)) + "\r\n\r\n")

out("┌──────┬──────┐ ╔══════╦══════╗ ┏━━━━━━┳━━━━━━┓ ╭──────╮  ▁▂▃▄▅▆▇█ ▏▎▍▌▋▊▉█  ░░▒▒▓▓██\r\n")
out("│ thin │ line │ ║double║ line ║ ┃ heavy┃ line ┃ │ round│  ▖▗▘▙▚▛▜▝▞▟ ⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏\r\n")
out("├──────┼──────┤ ╠══════╬══════╣ ┣━━━━━━╋━━━━━━┫ │ ┄┄┄┄ │  ⣀⣤⣶⣿⣷⣦⣄⡀ ┆┆┇┇┊┊┋┋\r\n")
out("└──────┴──────┘ ╚══════╩══════╝ ┗━━━━━━┻━━━━━━┛ ╰──────╯  \x1b[34m\ue0b2\x1b[44;37m git \x1b[0m\x1b[34m\ue0b0\ue0b4 \ue0b6\x1b[0m\r\n\r\n")
out("\x1b]8;;https://example.com/docs\x1b\\\x1b[4ma link\x1b[0m\x1b]8;;\x1b\\  ")
out("\x1b]8;;file:///etc/hosts\x1b\\\x1b[4ma link that may not open\x1b[0m\x1b]8;;\x1b\\\r\n\r\ncursor: ")
for shape, name in ((2, "block"), (4, "underline"), (6, "bar")):
    out(f"\r{ESC}K{ESC}{shape} qcursor: {name}")
    sys.stdout.flush()
    time.sleep(1)
