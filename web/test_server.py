"""Unit tests for the parts of web/server.py that do not need an emulator."""
import io
import os
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import server  # noqa: E402


class OriginTests(unittest.TestCase):
    def test_same_origin_allowed(self):
        self.assertTrue(server.origin_matches("http://127.0.0.1:12000", "127.0.0.1:12000"))

    def test_https_same_origin_allowed(self):
        self.assertTrue(server.origin_matches("https://host:12000", "host:12000"))

    def test_cross_origin_blocked(self):
        self.assertFalse(server.origin_matches("http://evil.example", "127.0.0.1:12000"))

    def test_missing_origin_allowed(self):
        self.assertTrue(server.origin_matches(None, "127.0.0.1:12000"))


class TokenTests(unittest.TestCase):
    def setUp(self):
        self._orig = server.WEB_TOKEN

    def tearDown(self):
        server.WEB_TOKEN = self._orig

    def test_no_token_configured_allows_everything(self):
        server.WEB_TOKEN = ""
        self.assertTrue(server.token_ok(None))
        self.assertTrue(server.token_ok("whatever"))

    def test_token_required_when_configured(self):
        server.WEB_TOKEN = "s3cret"
        self.assertTrue(server.token_ok("s3cret"))
        self.assertFalse(server.token_ok("wrong"))
        self.assertFalse(server.token_ok(None))


class KvmTests(unittest.TestCase):
    def test_returns_bool(self):
        self.assertIsInstance(server._kvm_usable(), bool)


class HostAbiTests(unittest.TestCase):
    def test_system_image_matches_the_host_abi(self):
        self.assertIn(server.HOST_ABI, ("x86_64", "arm64-v8a"))
        self.assertTrue(server.SYSTEM_IMAGE.endswith(";" + server.HOST_ABI))
        expected = "google_apis" if server.HOST_ABI == "arm64-v8a" else "default"
        self.assertEqual(server.IMAGE_FLAVOR, expected)
        self.assertIn(f";{expected};{server.HOST_ABI}", server.SYSTEM_IMAGE)

    def test_accel_is_a_valid_emulator_flag(self):
        self.assertIn(server._accel(), ("on", "off"))


class InstallBundleTests(unittest.TestCase):
    """A .xapk with an .obb installs the APKs and pushes the obb."""

    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self._orig = (server.DATA, server.sh, server.apk_package, server.third_party_packages)
        server.DATA = Path(self._tmp.name)
        self.calls = []

        def fake_sh(cmd, timeout=None):
            self.calls.append([str(c) for c in cmd])
            if "install-multiple" in cmd or "install" in cmd:
                return 0, "Success"
            return 0, ""

        server.sh = fake_sh
        server.apk_package = lambda p: "com.example.game"
        server.third_party_packages = lambda d: set()

    def tearDown(self):
        server.DATA, server.sh, server.apk_package, server.third_party_packages = self._orig
        self._tmp.cleanup()

    def _make_bundle(self) -> Path:
        path = Path(self._tmp.name) / "game.xapk"
        with zipfile.ZipFile(path, "w") as z:
            z.writestr("base.apk", b"not-a-real-apk")
            z.writestr("config.arm64.apk", b"split")
            z.writestr("Android/obb/com.example.game/main.1.obb", b"obb-bytes")
        return path

    def test_installs_splits_and_pushes_obb(self):
        bundle = self._make_bundle()
        handler = object.__new__(server.Handler)
        d = {"port": 5554, "serial": None}
        pkg = handler._install_apk(d, bundle.read_bytes(), "game.xapk")
        self.assertEqual(pkg, "com.example.game")
        joined = [" ".join(c) for c in self.calls]
        self.assertTrue(any("install-multiple" in j for j in joined), joined)
        self.assertTrue(any("push" in j and "/sdcard/Android/obb/com.example.game/main.1.obb" in j for j in joined), joined)


if __name__ == "__main__":
    unittest.main()
