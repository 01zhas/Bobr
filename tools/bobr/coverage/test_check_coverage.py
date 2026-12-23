"""Run: python3 -m unittest discover -s tools/bobr/coverage"""
import shutil
import tempfile
import unittest
from pathlib import Path

import check_coverage

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
P = "org.jkiss.dbeaver."


class CoverageTest(unittest.TestCase):
    def errors_after(self, edit, file="map.tsv"):
        """Errors for a copy of the map with edit() applied to the lines of one file."""
        with tempfile.TemporaryDirectory() as tmp:
            for name in ("map.tsv", "extension-points.tsv", "scenarios.tsv"):
                shutil.copy(HERE / name, tmp)
            path = Path(tmp) / file
            lines = path.read_text(encoding="utf-8").splitlines()
            path.write_text("\n".join(edit(lines)) + "\n", encoding="utf-8")
            return check_coverage.check(ROOT, Path(tmp))[-1]

    def edit_row(self, name, column, value):
        def edit(lines):
            index = next(i for i, line in enumerate(lines) if line.split("\t")[1] == name)
            cells = lines[index].split("\t")
            cells[lines[0].split("\t").index(column)] = value
            return [*lines[:index], "\t".join(cells), *lines[index + 1:]]
        return self.errors_after(edit)

    def without(self, name):
        return self.errors_after(lambda lines: [line for line in lines if line.split("\t")[1] != name])

    def test_map_matches_tree(self):
        self.assertEqual([], self.errors_after(lambda lines: lines))

    def test_removed_module_and_test_are_named(self):
        self.assertEqual([f"bundle {P}model.lsm: is in the tree but not in map.tsv"], self.without(P + "model.lsm"))
        self.assertEqual([f"test {P}ext.sqlite.test: is in the tree but not in map.tsv"],
                         self.without(P + "ext.sqlite.test"))

    def test_removed_issue_is_named(self):
        self.assertEqual([f"bundle {P}ext.wmi: no Linear issue"], self.edit_row(P + "ext.wmi", "issues", ""))

    def test_unknown_module_is_named(self):
        self.assertEqual(["bundle ghost: is in map.tsv but not in the tree"],
                         self.errors_after(lambda lines: [*lines, "bundle\tghost\tcore\tBOBR-74\t\tjava"]))

    def test_port_needs_an_existing_rust_check(self):
        self.assertEqual([f"bundle {P}ext.wmi: state 'rust' without a Rust check"],
                         self.edit_row(P + "ext.wmi", "state", "rust"))
        self.assertEqual([f"bundle {P}ext.wmi: Rust check no/such.rs does not exist"],
                         self.edit_row(P + "ext.wmi", "checks", "no/such.rs"))

    def test_excluded_module_is_accepted(self):
        self.assertEqual([], self.edit_row(P + "ext.wmi", "state", "excluded"))

    def test_deferred_module_is_accepted(self):
        self.assertEqual([], self.edit_row(P + "ext.wmi", "state", "deferred"))

    def test_extension_points_need_a_known_fate_and_a_row(self):
        def edit(lines):
            return [line.replace("\texporter\t", "\tmagic\t") for line in lines
                    if not line.startswith("org.jkiss.dbeaver.task\t")]
        self.assertEqual(
            ["extension point org.jkiss.dbeaver.dataTransfer: unknown fate 'magic'",
             "extension point org.jkiss.dbeaver.task: is in the tree but not in extension-points.tsv"],
            self.errors_after(edit, "extension-points.tsv"))


if __name__ == "__main__":
    unittest.main()
