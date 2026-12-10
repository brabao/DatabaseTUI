"""Tests of demos/mcp_agent.py: python3 -m unittest discover -s demos -p '*_test.py'."""

import io
import json
import os
import sqlite3
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)

import mcp_agent  # noqa: E402

BINARY = os.path.join(HERE, "..", "target", "debug", "databasetui")


class Pure(unittest.TestCase):
    def test_pick_walks_keys_and_indexes(self):
        self.assertEqual(mcp_agent.pick({"rows": [{"name": "a"}]}, "rows.0.name"), "a")

    def test_pick_of_a_missing_path_fails(self):
        with self.assertRaises(mcp_agent.ScenarioError):
            mcp_agent.pick({"rows": []}, "rows.0.name")

    def test_fill_replaces_captures(self):
        self.assertEqual(mcp_agent.fill("{{a}} and {{b}}", {"a": "x", "b": 2}), "x and 2")

    def test_fill_shows_whole_floats_without_decimals(self):
        self.assertEqual(mcp_agent.fill("{{a}} and {{b}}", {"a": 5670.0, "b": 5661.12}), "5670 and 5661.12")

    def test_wrap_breaks_long_sql_at_spaces(self):
        sql = "select c.name from orders o join customers c on c.id = o.customer_id"
        lines = mcp_agent.wrap(sql, 30)
        self.assertEqual(" ".join(lines), sql)
        self.assertTrue(all(len(line) <= 30 for line in lines), lines)
        self.assertGreater(len(lines), 1)

    def test_wrap_keeps_a_word_longer_than_the_width_whole(self):
        self.assertEqual(mcp_agent.wrap("select averyveryverylongname", 10), ["select", "averyveryverylongname"])

    def test_fill_without_capture_fails(self):
        with self.assertRaises(KeyError):
            mcp_agent.fill("{{a}}", {})

    def test_summary_of_query_counts_rows(self):
        self.assertEqual(mcp_agent.summary("query", {"rows": [{}, {}]}), "2 rows")
        self.assertEqual(mcp_agent.summary("query", {"rows": [{}]}), "1 row")

    def test_summary_of_execute_counts_affected(self):
        self.assertEqual(mcp_agent.summary("execute", {"rows_affected": 1}), "1 row affected")

    def test_banner_names_the_server_and_its_tools(self):
        self.assertEqual(
            mcp_agent.banner(["/x/target/release/databasetui", "mcp", "--write"], 6),
            "agent · databasetui mcp --write · 6 tools",
        )

    def test_summary_of_list_tables_names_them(self):
        tables = {"tables": [{"name": "customers"}, {"name": "orders"}]}
        self.assertEqual(mcp_agent.summary("list_tables", tables), "customers, orders")


def shop(path):
    """A small copy of the demo database of scripts/demo-db.sh."""
    db = sqlite3.connect(path)
    db.executescript(
        """
        CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL);
        CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER NOT NULL, total REAL NOT NULL,
                             note TEXT, created_at TEXT NOT NULL);
        INSERT INTO customers VALUES (1, 'Ana Souza 1', 'a@example.com'), (2, 'Zoë Müller 2', 'z@example.com'),
                                     (3, 'João Pereira 3', 'j@example.com');
        INSERT INTO orders VALUES (7, 1, 10.0, NULL, '2025-01-01'), (8, 2, 99.5, NULL, '2025-01-02'),
                                  (9, 3, 40.0, NULL, '2025-01-03'), (10, 2, 0.5, NULL, '2025-01-04');
        """
    )
    db.commit()
    db.close()


@unittest.skipUnless(os.path.exists(BINARY), "needs target/debug/databasetui (cargo build)")
class AgainstTheServer(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        root = self.dir.name
        self.db = os.path.join(root, "shop.db")
        shop(self.db)
        os.makedirs(os.path.join(root, "home", "config"))
        with open(os.path.join(root, "home", "config", "connections.toml"), "w") as f:
            f.write(f'[[connection]]\nid = "local"\nname = "local"\nkind = "sqlite"\npath = {json.dumps(self.db)}\n')
        self.env = dict(os.environ, DATABASETUI_HOME=os.path.join(root, "home"))
        with open(os.path.join(HERE, "mcp", "orders.json")) as f:
            self.steps = json.load(f)

    def note(self):
        db = sqlite3.connect(self.db)
        try:
            return db.execute("select note from orders where id = 7").fetchone()[0]
        finally:
            db.close()

    def tearDown(self):
        self.dir.cleanup()

    def run_scenario(self, answers):
        out = io.StringIO()
        mcp_agent.run(self.steps, [BINARY, "mcp", "--write"], io.StringIO(answers), out, env=self.env)
        return out.getvalue()

    def _answers(self):
        lines = []
        for step in self.steps:
            if "user" in step:
                lines.append(step["user"])
            if step.get("approve"):
                lines.append("y")
        return "\n".join(lines) + "\n"

    def test_runs_scenario_against_the_server(self):
        out = self.run_scenario(self._answers())
        self.assertIn("agent · databasetui mcp --write · 6 tools", out)
        self.assertIn("Zoë Müller 2", out)
        self.assertIn("leads with 100 spent", out)
        note = self.note()
        self.assertEqual(note, "Priority shipping")

    def test_a_refused_approval_writes_nothing(self):
        answers = self._answers().replace("\ny\n", "\nn\n")
        with self.assertRaises(mcp_agent.ScenarioError):
            self.run_scenario(answers)
        note = self.note()
        self.assertIsNone(note)

    def test_unexpected_typing_fails(self):
        with self.assertRaises(mcp_agent.ScenarioError):
            self.run_scenario("something else\n")


if __name__ == "__main__":
    unittest.main()
