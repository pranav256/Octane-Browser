import unittest
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory

from check_windows_form_receipt import KIT, load, validate


@unittest.skipUnless(KIT.exists(), "requires the local Windows kit run")
class ReceiptTests(unittest.TestCase):
    def setUp(self):
        self.kit = load(KIT)
        self.receipt = deepcopy(self.kit["verified"]["receipt"])

    def reject(self, receipt):
        with self.assertRaises(ValueError):
            validate(receipt, self.kit)

    def test_real_run(self):
        validate(self.receipt, self.kit)
        self.reject(self.kit["tamper"]["receipt"])
        for check in self.receipt["checks"]:
            check["output"] = check["output"].replace("\r\n", "\n")
        validate(self.receipt, self.kit)

    def test_fields(self):
        for change in (
            {"manifest": "0" * 64},
            {"passed": 1},
            {"error": "failed"},
            {"architecture": "Arm64"},
            {"windows": "Linux"},
            {"started": self.receipt["finished"]},
            {"finished": "2020-01-01T00:00:00.0000000+00:00"},
            {"started": "2020-02-31T00:00:00.0000000+00:00"},
        ):
            with self.subTest(change=change):
                self.reject({**self.receipt, **change})

    def test_rebranded_kit_requires_matching_names(self):
        for receipt in (self.kit["verified"]["receipt"], self.receipt):
            for check in receipt["checks"][:2]:
                check["name"] = "volteia-entry-native.exe"
        validate(self.receipt, self.kit)
        self.receipt["checks"][0]["name"] = "octane-entry-native.exe"
        self.reject(self.receipt)

    def test_checks(self):
        checks = self.receipt["checks"]
        for changed in (
            checks[:-1],
            checks + checks[:1],
            checks[::-1],
            [checks[1], checks[0], checks[2]],
        ):
            self.reject(dict(self.receipt, checks=changed))
        for i, check in enumerate(checks):
            for change in (
                {"exit": 1},
                {"exit": False},
                {"name": "other"},
                {"output": "partial"},
            ):
                with self.subTest(index=i, change=change):
                    changed = checks.copy()
                    changed[i] = {**check, **change}
                    self.reject(dict(self.receipt, checks=changed))

    def test_every_probe_line_required_exactly(self):
        probe = self.receipt["checks"][2]
        lines = probe["output"].splitlines(keepends=True)
        for i, line in enumerate(lines):
            with self.subTest(index=i):
                probe["output"] = "".join(lines[:i] + lines[i + 1 :])
                self.reject(self.receipt)
                probe["output"] += line * 2
                self.reject(self.receipt)

    def test_bad_reference(self):
        for key in ("exit", "leftovers"):
            run = dict(self.kit["verified"], **{key: 1})
            with self.assertRaises(ValueError):
                validate(self.receipt, dict(self.kit, verified=run))


class FileTests(unittest.TestCase):
    def test_bom_and_duplicate_keys(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "form-result-test.json"
            path.write_text('{"passed":true}', encoding="utf-8-sig")
            self.assertEqual(load(path), {"passed": True})
            path.write_text('{"passed":false,"passed":true}', encoding="utf-8")
            with self.assertRaises(ValueError):
                load(path)


if __name__ == "__main__":
    unittest.main()
