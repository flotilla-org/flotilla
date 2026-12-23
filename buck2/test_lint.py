"""buck2/lint.py's reading of the graph Clippy builds (#5257).

    python3 -m unittest discover -s buck2 -p test_lint.py
"""
import unittest

import lint

TARGET, HOST = "prelude//platforms:default#a8ac7ec86a6bee54", "root//buck2/platforms:host#ee1c31cf4dfab7a7"


def action(label, platform, number, **attributes):
    return {f"(target: `{label} ({platform})`, id: `{number}`)": attributes}


class BuiltForTarget(unittest.TestCase):
    def test_checks_lints_and_the_host_s_programs_are_not_reported(self):
        actions = (
            action("root//p:lib", TARGET, 1, category="rustc", identifier="check")
            | action("root//p:lib", TARGET, 2, category="clippy", identifier="")
            | action("root//p:build-script", HOST, 3, category="rustc", identifier="link [pic]")
            | action("root//third-party:syn-3", HOST, 4, category="rustc", identifier="rlib [pic]")
            | action("root//p:lib", TARGET, 5, category="deps", identifier="1")
        )
        self.assertEqual(lint.built_for_target(actions), {})

    def test_a_linked_program_and_the_libraries_below_it_are_reported_by_kind(self):
        actions = (
            action("root//p:p-bin-p", TARGET, 1, category="rustc", identifier="link [pic]")
            | action("root//p:lib", TARGET, 2, category="rustc", identifier="rlib [pic]")
            | action("root//p:lib", TARGET, 3, category="rustc", identifier="metadata [pic]")
        )
        self.assertEqual(lint.built_for_target(actions),
                         {"link [pic]": {"root//p:p-bin-p"}, "rlib [pic]": {"root//p:lib"}, "metadata [pic]": {"root//p:lib"}})


if __name__ == "__main__":
    unittest.main()
