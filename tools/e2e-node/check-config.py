"""Checks the config files of the egg in egg.json once the daemon has set their keys: each key
holds its value, and everything else in the file is as the install left it.

usage: python3 check-config.py SERVER_DIRECTORY PORT NAME EDITION
"""

import configparser
import json
import pathlib
import re
import sys
from xml.etree import ElementTree

root = pathlib.Path(sys.argv[1])
port = int(sys.argv[2])
name = sys.argv[3]
edition = sys.argv[4]
wrong = []


def expect(what, got, wanted):
    if got != wanted:
        wrong.append(f"{what}: {got!r}, not {wanted!r}")


def read(path):
    return (root / path).read_text(encoding="utf-8")


def properties(path):
    values = {}
    for line in read(path).splitlines():
        if line.strip() and not line.lstrip().startswith(("#", "!")):
            key, _, value = line.partition("=")
            values[key.strip()] = re.sub(r"\\(.)", r"\1", value.lstrip())
    return values


def server_properties():
    expect(
        "server.properties",
        properties("server.properties"),
        {
            "keep": "this",
            "motd": name,
            "server-port": str(port),
            "server-ip": "0.0.0.0",
            "max-players": "10",
            "edition": edition,
        },
    )


def made_by_daemon():
    expect("made/by-daemon.properties", properties("made/by-daemon.properties"), {"port": str(port)})


def yaml():
    # Read line by line: CI's Python need not have a YAML library.
    lines = [line.strip() for line in read("config/settings.yml").splitlines() if line.strip()]
    values = {}
    for line in lines:
        key, _, value = line.removeprefix("- ").partition(":")
        values[key] = value.strip()
    expect("config/settings.yml keys", sorted(values), ["keep", "listeners", "name", "port"])
    expect("config/settings.yml list items", sum(line.startswith("- ") for line in lines), 1)
    expect("config/settings.yml keep", values.get("keep"), "this")
    # Unquoted, so that it is a number.
    expect("config/settings.yml port", values.get("port"), str(port))
    text = values.get("name", "")
    if text[:1] == "'" == text[-1:]:
        text = text[1:-1].replace("''", "'")
    elif text[:1] == '"' == text[-1:]:
        text = json.loads(text)
    expect("config/settings.yml name", text, name)


def json_file():
    got = json.loads(read("config.json"))
    expect("config.json", got, {"keep": "this", "net": {"port": port, "name": name, "enabled": True}})
    # `True == 1` to Python.
    expect("config.json enabled", type(got["net"]["enabled"]), bool)


def xml():
    settings = ElementTree.fromstring(read("settings.xml"))
    expect("settings.xml root", settings.tag, "Settings")
    expect(
        "settings.xml",
        [(child.tag, child.text) for child in settings],
        [("Keep", "this"), ("Port", str(port)), ("Name", name)],
    )


def ini():
    parsed = configparser.ConfigParser(interpolation=None)
    parsed.optionxform = str
    parsed.read_string(read("conf.ini"))
    expect("conf.ini sections", parsed.sections(), ["Server"])
    expect("conf.ini", dict(parsed["Server"]), {"Keep": "this", "Port": str(port), "Name": name})


def lines():
    expect("start.cfg", read("start.cfg").splitlines(), ["keep this", f'hostname "{name}"'])


def absent():
    # The parser `file` only replaces lines that are there.
    expect("absent.cfg exists", (root / "absent.cfg").exists(), False)


for check in (server_properties, made_by_daemon, yaml, json_file, xml, ini, lines, absent):
    try:
        check()
    except Exception as error:
        wrong.append(f"{check.__name__}: {type(error).__name__}: {error}")

if wrong:
    sys.exit("\n".join(wrong))
