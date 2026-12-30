"""The source panel's database for tools/e2e-migration.sh.

database.py dump <container> <file>                 every table and row, as JSON
database.py compare <before> <after> <identifier>   fails on any change but the key's last use
"""

import json
import subprocess
import sys


def query(container, sql):
    command = ["docker", "exec", container, "sh", "-c",
               'exec mariadb -uroot -p"$MARIADB_ROOT_PASSWORD" --batch --default-character-set=utf8mb4 panel -e "$0"', sql]
    return subprocess.run(command, check=True, capture_output=True).stdout.decode().split("\n")[:-1]


def dump(container):
    tables = {}
    for table in query(container, "SHOW TABLES")[1:]:
        schema = query(container, f"SHOW CREATE TABLE `{table}`")[1:]
        rows = query(container, f"SELECT * FROM `{table}`")
        columns = rows[0].split("\t") if rows else []
        tables[table] = {"schema": schema, "columns": columns, "rows": sorted(rows[1:])}
    return tables


def compare(before, after, identifier):
    problems, allowed = [], []
    for table in sorted(before.keys() | after.keys()):
        old, new = before.get(table), after.get(table)
        if old == new:
            continue
        if table == "api_keys" and old and new and old["schema"] == new["schema"] and len(old["rows"]) == len(new["rows"]):
            key = old["columns"].index("identifier")
            was = {row.split("\t")[key]: row.split("\t") for row in old["rows"]}
            for row in new["rows"]:
                cells = row.split("\t")
                previous = was.get(cells[key])
                if previous is None:
                    problems.append(f"api_keys: a new row {cells[key]}")
                    continue
                for column, a, b in zip(new["columns"], previous, cells):
                    if a == b:
                        continue
                    change = f"api_keys.{column} of {cells[key]}: {a} -> {b}"
                    # What Pterodactyl itself notes: that the key was used. Saving that also moves the
                    # row's updated_at.
                    used = new["columns"].index("last_used_at")
                    noted = column == "last_used_at" or (column == "updated_at" and previous[used] != cells[used])
                    (allowed if cells[key] == identifier and noted else problems).append(change)
            continue
        gone = sorted(set((old or {}).get("rows", [])) - set((new or {}).get("rows", [])))
        come = sorted(set((new or {}).get("rows", [])) - set((old or {}).get("rows", [])))
        problems.append(f"{table}: changed; rows gone {gone[:5]}, rows new {come[:5]}")
    activity = len(after.get("activity_logs", {}).get("rows", []))
    print(f"compared {len(after)} tables; activity_logs has {activity} rows before and after", file=sys.stderr)
    for change in allowed:
        print(f"allowed: {change}")
    for problem in problems:
        print(problem, file=sys.stderr)
    return 1 if problems else 0


if __name__ == "__main__":
    if sys.argv[1] == "dump":
        with open(sys.argv[3], "w", encoding="utf-8") as file:
            json.dump(dump(sys.argv[2]), file)
    else:
        with open(sys.argv[2], encoding="utf-8") as a, open(sys.argv[3], encoding="utf-8") as b:
            sys.exit(compare(json.load(a), json.load(b), sys.argv[4]))
