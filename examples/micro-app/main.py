"""A micro app to start from: notes kept in SQLite, by a form or by JSON.

What makes it one: `app` in main.py, its libraries in requirements.txt, what
it keeps in SHUR_DATA_DIR, and links that are relative, since it answers
under a path (`/notes/`).
"""

import html
import os
import sqlite3
from contextlib import closing

from fastapi import FastAPI, Form
from fastapi.responses import HTMLResponse, RedirectResponse
from pydantic import BaseModel, Field

FILE = os.path.join(os.environ.get("SHUR_DATA_DIR", "."), "notes.db")
app = FastAPI(title="Notes")


class Note(BaseModel):
    text: str = Field(min_length=1, max_length=1000)


def base():
    # One connection a request: FastAPI answers on several threads.
    return closing(sqlite3.connect(FILE, timeout=10))


with base() as db, db:
    db.execute("CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, text TEXT NOT NULL)")


def keep(text):
    with base() as db, db:
        return db.execute("INSERT INTO notes (text) VALUES (?)", (text,)).lastrowid


@app.get("/api/notes")
def notes():
    with base() as db:
        rows = db.execute("SELECT id, text FROM notes ORDER BY id DESC LIMIT 100").fetchall()
    return [{"id": number, "text": text} for number, text in rows]


@app.post("/api/notes", status_code=201)
def add(note: Note):
    return {"id": keep(note.text)}


@app.post("/add")
def add_by_form(text: str = Form(min_length=1, max_length=1000)):
    keep(text)
    return RedirectResponse("./", status_code=303)


@app.get("/", response_class=HTMLResponse)
def page():
    items = "".join(f"<li>{html.escape(note['text'])}</li>" for note in notes())
    return f"""<!doctype html><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Notes</title><style>body{{font:16px system-ui;max-width:40rem;margin:2rem auto;padding:0 1rem}}</style>
<h1>Notes</h1><form method="post" action="add"><input name="text" maxlength="1000" required autofocus> <button>Add</button></form>
<ul>{items}</ul><p><a href="docs">API</a></p>"""
