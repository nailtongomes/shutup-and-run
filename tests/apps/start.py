"""What src/apps/start.py makes of a repository, with nothing installed and
no Docker: scripts/lint-config.sh runs it, in under a second."""
import importlib.util
import os
import pathlib
import tempfile
import unittest

FILE = pathlib.Path(__file__).resolve().parents[2] / "src/apps/start.py"


class Start(unittest.TestCase):
    def setUp(self):
        spec = importlib.util.spec_from_file_location("start", FILE)
        self.start = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(self.start)
        self.installed, self.said = [], []
        self.start.install = self.installed.append
        self.start.has = lambda module: False
        self.start.say = self.said.append
        self.env = dict(os.environ)
        self.addCleanup(lambda: (os.environ.clear(), os.environ.update(self.env)))
        os.environ.update(PORT="9000", SHUR_APP_PATH="/pdf", PYTHONPATH="libs")

    def here(self, files):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        for name, text in files.items():
            path = pathlib.Path(folder.name, name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
        self.start.HERE = folder.name

    def runs(self, name, text):
        self.here({name: text})
        self.installed.clear()
        return self.start.found()[1:]

    def test_what_uvicorn_serves(self):
        for name, text, where in [
            ("main.py", "from fastapi import FastAPI\napp = FastAPI(title='x')\n", "main:app"),
            ("app.py", "import fastapi\napi = fastapi.FastAPI(\n    title='x',\n)\n", "app:api"),
            ("app/main.py", "app: FastAPI = FastAPI()\n", "app.main:app"),
            ("server.py", "app = Starlette()\n", "server:app"),
        ]:
            command = self.runs(name, text)
            self.assertEqual(command[:7], ["-m", "uvicorn", where, "--host", "0.0.0.0", "--port", "9000"])
            self.assertEqual(command[command.index("--root-path") + 1], "/pdf")
            self.assertEqual(self.installed, [["uvicorn"]])

    def test_one_in_src_is_imported_from_there(self):
        self.assertEqual(self.runs("src/main.py", "app = Litestar()\n")[2], "main:app")
        self.assertTrue(os.environ["PYTHONPATH"].endswith("/src"))

    def test_flask_and_a_plain_program(self):
        command = self.runs("app.py", "from flask import Flask\nsite = Flask(__name__)\n")
        self.assertEqual(command, ["-m", "flask", "--app", "app:site", "run", "--host", "0.0.0.0", "--port", "9000"])
        self.assertEqual(self.runs("server.py", "# app = FastAPI()\nprint(1)\n"), ["-u", "server.py"])
        self.assertEqual(self.installed, [])

    def test_nothing_to_start_is_said(self):
        self.here({"notes.py": "app = FastAPI()\n"})
        with self.assertRaises(SystemExit) as end:
            self.start.found()
        self.assertEqual(end.exception.code, self.start.NOTHING)
        self.assertIn("main.py", self.said[-1])

    def test_its_libraries(self):
        project = "[project]\nname = 'x'\ndependencies = ['flask==3.1.0']\n"
        self.here({"pyproject.toml": project})
        self.assertEqual(self.start.wanted(), ["flask==3.1.0"])
        self.here({"pyproject.toml": project, "requirements.txt": "httpx\n"})
        self.assertEqual(self.start.wanted()[0], "-r")
        self.here({"pyproject.toml": "[tool.ruff]\nline-length = 100\n"})
        self.assertEqual(self.start.wanted(), [])
        self.here({"main.py": ""})
        self.assertEqual(self.start.wanted(), [])

    def test_a_list_it_does_not_read_is_said(self):
        for text in [
            "[tool.poetry.dependencies]\npython = '^3.12'\nfastapi = '*'\n",
            "[project]\nname = 'x'\ndynamic = ['dependencies']\n",
            "[project\n",
        ]:
            self.here({"pyproject.toml": text})
            with self.assertRaises(SystemExit):
                self.start.wanted()
            self.assertIn("requirements.txt", self.said[-1])
        self.here({"pyproject.toml": "[tool.poetry.dependencies]\npython = '^3.12'\n"})
        self.assertEqual(self.start.wanted(), [])


if __name__ == "__main__":
    unittest.main()
