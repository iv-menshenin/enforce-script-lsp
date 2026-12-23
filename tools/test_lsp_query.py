#!/usr/bin/env python3
"""Unit tests for tools/lsp_query.py pure helpers (no LSP server required)."""

import contextlib
import io
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lsp_query as q  # noqa: E402


def rng(sl, sc, el, ec):
    return {
        "start": {"line": sl, "character": sc},
        "end": {"line": el, "character": ec},
    }


def sym(name, kind, r, sel, children=None):
    item = {"name": name, "kind": kind, "range": r, "selectionRange": sel}
    if children is not None:
        item["children"] = children
    return item


class TestLspRangeContains(unittest.TestCase):
    def test_half_open_interval(self):
        r = rng(1, 2, 1, 5)
        self.assertFalse(q.lsp_range_contains(r, 1, 1))
        self.assertTrue(q.lsp_range_contains(r, 1, 2))
        self.assertTrue(q.lsp_range_contains(r, 1, 4))
        self.assertFalse(q.lsp_range_contains(r, 1, 5))

    def test_empty_range_includes_start_point_only(self):
        r = rng(3, 4, 3, 4)
        self.assertTrue(q.lsp_range_contains(r, 3, 4))
        self.assertFalse(q.lsp_range_contains(r, 3, 5))

    def test_multiline_end_exclusive(self):
        r = rng(1, 2, 3, 4)
        self.assertTrue(q.lsp_range_contains(r, 2, 100))
        self.assertTrue(q.lsp_range_contains(r, 3, 3))
        self.assertFalse(q.lsp_range_contains(r, 3, 4))
        self.assertFalse(q.lsp_range_contains(r, 4, 0))


class TestDeclarationSignatureHint(unittest.TestCase):
    def test_return_type_before_name_is_signature(self):
        text = "bool Process(int x)\n"
        symbols = [sym("Process", 6, rng(0, 0, 0, 20), rng(0, 5, 0, 12))]
        found = q.find_declaration_signature_symbol(symbols, 0, 2, text)
        self.assertIsNotNone(found)
        self.assertEqual(found["name"], "Process")
        # Cursor on the actual name is not a signature hint.
        self.assertIsNone(q.find_declaration_signature_symbol(symbols, 0, 6, text))

    def test_modifier_before_range_start_is_signature(self):
        text = "static bool Process(int x)\n"
        symbols = [sym("Process", 12, rng(0, 7, 0, 27), rng(0, 12, 0, 19))]
        found = q.find_declaration_signature_symbol(symbols, 0, 2, text)
        self.assertIsNotNone(found)
        self.assertEqual(found["name"], "Process")
        found_type = q.find_declaration_signature_symbol(symbols, 0, 8, text)
        self.assertEqual(found_type["name"], "Process")
        self.assertIsNone(q.find_declaration_signature_symbol(symbols, 0, 13, text))

    def test_cursor_on_other_symbol_name_has_no_false_hint(self):
        # `class A { void F() {} }` — cursor on `A` must not hint about `F`.
        text = "class A { void F() {} }"
        class_sym = sym(
            "A",
            5,
            rng(0, 0, 0, 22),
            rng(0, 6, 0, 7),
            [sym("F", 6, rng(0, 11, 0, 20), rng(0, 16, 0, 17))],
        )
        self.assertIsNone(
            q.find_declaration_signature_symbol([class_sym], 0, 6, text)
        )

    def test_cursor_on_same_line_earlier_field_does_not_hint_next_field(self):
        # `int a; int b;` — cursor on `a` must not hint about `b`.
        text = "int a; int b;"
        symbols = [
            sym("a", 8, rng(0, 0, 0, 6), rng(0, 4, 0, 5)),
            sym("b", 8, rng(0, 7, 0, 13), rng(0, 11, 0, 12)),
        ]
        self.assertIsNone(q.find_declaration_signature_symbol(symbols, 0, 4, text))
        self.assertIsNone(q.find_declaration_signature_symbol(symbols, 0, 11, text))
        # Type token of `a` is a signature position for `a`.
        found = q.find_declaration_signature_symbol(symbols, 0, 0, text)
        self.assertEqual(found["name"], "a")
        # Whitespace between declarations is not a signature hint.
        self.assertIsNone(q.find_declaration_signature_symbol(symbols, 0, 6, text))

    def test_static_modifier_inside_class_hints_method(self):
        text = "class A { static bool F() {} }"
        static_col = text.index("static")
        class_sym = sym(
            "A",
            5,
            rng(0, 0, 0, len(text)),
            rng(0, 6, 0, 7),
            [
                sym(
                    "F",
                    6,
                    rng(0, text.index("bool"), 0, len(text) - 1),
                    rng(0, text.index("F"), 0, text.index("F") + 1),
                )
            ],
        )
        found = q.find_declaration_signature_symbol(
            [class_sym], 0, static_col + 1, text
        )
        self.assertIsNotNone(found)
        self.assertEqual(found["name"], "F")

    def test_compute_signature_hint_and_follow(self):
        text = "bool Process(int x)\n"

        class FakeSession:
            def __init__(self, source):
                self.texts = {"file:///test.c": source}
                self.symbols = [
                    sym("Process", 12, rng(0, 0, 0, 20), rng(0, 5, 0, 12))
                ]

            def request_document_symbols(self, uri):
                return (self.symbols, None, None)

        session = FakeSession(text)
        hint, follow = q.compute_signature_hint(
            session, "file:///test.c", 1, 3, True
        )
        self.assertIn("inside declaration signature of 'Process'", hint)
        self.assertEqual(
            follow,
            {"name": "Process", "line": 1, "col": 6},
        )
        hint, follow = q.compute_signature_hint(
            session, "file:///test.c", 1, 7, False
        )
        self.assertIsNone(hint)
        self.assertIsNone(follow)


class TestEnclosing(unittest.TestCase):
    def setUp(self):
        self.class_symbol = sym(
            "TutorialBase",
            5,
            rng(0, 0, 20, 0),
            rng(0, 6, 0, 19),
            [
                sym("m_Health", 8, rng(7, 4, 7, 20), rng(7, 8, 7, 16)),
                sym("TutorialBase", 6, rng(10, 4, 14, 5), rng(10, 9, 10, 21)),
                sym("GetHealth", 6, rng(15, 4, 19, 5), rng(15, 9, 15, 18)),
            ],
        )
        self.function_symbol = sym(
            "TopFunc", 12, rng(22, 0, 25, 1), rng(22, 5, 22, 12)
        )
        self.symbols = [self.class_symbol, self.function_symbol]

    def test_field_inside_class(self):
        self.assertEqual(
            q.enclosing_for_position(self.symbols, 7, 9), "TutorialBase"
        )

    def test_constructor_inside_class(self):
        self.assertEqual(
            q.enclosing_for_position(self.symbols, 11, 5),
            "TutorialBase.TutorialBase",
        )

    def test_method_inside_class(self):
        self.assertEqual(
            q.enclosing_for_position(self.symbols, 16, 9),
            "TutorialBase.GetHealth",
        )

    def test_class_body_outside_members(self):
        self.assertEqual(q.enclosing_for_position(self.symbols, 2, 1), "TutorialBase")

    def test_class_name_itself(self):
        self.assertEqual(q.enclosing_for_position(self.symbols, 0, 7), "TutorialBase")

    def test_method_name_itself(self):
        self.assertEqual(
            q.enclosing_for_position(self.symbols, 15, 10), "TutorialBase.GetHealth"
        )

    def test_top_level_function(self):
        self.assertEqual(q.enclosing_for_position(self.symbols, 23, 1), "TopFunc")

    def test_field_inside_class_label(self):
        chain = [self.class_symbol, self.class_symbol["children"][0]]
        self.assertEqual(q.enclosing_label_for_chain(chain), "TutorialBase")

    def test_outside_symbols(self):
        self.assertIsNone(q.enclosing_for_position(self.symbols, 30, 0))
        self.assertIsNone(q.enclosing_for_position(None, 0, 0))


class TestHoverSummary(unittest.TestCase):
    def test_markdown_code_fence(self):
        res = {
            "contents": {
                "kind": "markdown",
                "value": "```enforcescript\n(method) Check(PlayerBase player): Primitive(\"bool\")\n```",
            }
        }
        self.assertEqual(
            q.hover_summary(res),
            '(method) Check(PlayerBase player): Primitive("bool")',
        )

    def test_truncation_and_empty(self):
        long_line = "(method) " + "X" * 200
        res = {"contents": {"value": f"```enforcescript\n{long_line}\n```"}}
        summary = q.hover_summary(res)
        self.assertLessEqual(len(summary), 120)
        self.assertTrue(summary.endswith("..."))
        self.assertIsNone(q.hover_summary(None))
        self.assertIsNone(q.hover_summary({"contents": {"value": "```\n```"}}))


class TestCallHierarchyFormatting(unittest.TestCase):
    def target_item(self):
        return {
            "name": "Check",
            "detail": "X",
            "uri": "file:///tmp/mod/X.c",
            "range": rng(2, 4, 6, 5),
            "selectionRange": rng(2, 16, 2, 21),
        }

    def test_target_info_prefers_selection_range(self):
        info = q.call_hierarchy_target_info(self.target_item())
        self.assertEqual(info["name"], "Check")
        self.assertEqual(info["detail"], "X")
        self.assertEqual(info["path"], "/tmp/mod/X.c")
        self.assertEqual(info["line"], 3)
        self.assertEqual(info["col"], 17)
        self.assertIsNone(q.call_hierarchy_target_info(None))

    def test_target_info_normalizes_name_to_string(self):
        info = q.call_hierarchy_target_info(
            {"name": 42, "uri": "file:///tmp/mod/X.c", "selectionRange": rng(0, 0, 0, 2)}
        )
        self.assertEqual(info["name"], "42")
        info = q.call_hierarchy_target_info(
            {"name": None, "uri": "file:///tmp/mod/X.c", "selectionRange": rng(0, 0, 0, 2)}
        )
        self.assertEqual(info["name"], "")

    def test_header_with_and_without_detail(self):
        self.assertEqual(
            q.call_hierarchy_header("incoming", self.target_item()),
            "incoming calls for Check (X) /tmp/mod/X.c:3:17:",
        )
        no_detail = self.target_item()
        no_detail.pop("detail")
        self.assertEqual(
            q.call_hierarchy_header("outgoing", no_detail),
            "outgoing calls for Check /tmp/mod/X.c:3:17:",
        )

    def test_format_incoming_calls_uses_from_uri(self):
        # Caller is in Y.c, callee (target) is in X.c; fromRanges belong to
        # the caller (`from.uri`).
        calls = [
            {
                "from": {
                    "name": "Start",
                    "detail": "X",
                    "uri": "file:///tmp/mod/Y.c",
                    "selectionRange": rng(0, 9, 0, 14),
                },
                "fromRanges": [rng(4, 8, 4, 13), rng(5, 8, 5, 13)],
            }
        ]
        self.assertEqual(
            q.format_call_hierarchy_calls("incoming", self.target_item(), calls),
            [
                "incoming calls for Check (X) /tmp/mod/X.c:3:17:",
                "- Start (X)  /tmp/mod/Y.c:1:10",
                "    from /tmp/mod/Y.c:5:9",
                "    from /tmp/mod/Y.c:6:9",
                "--- 1 incoming calls ---",
            ],
        )

    def test_format_outgoing_calls_uses_caller_uri(self):
        # Caller (requested item) is in X.c, callee is in Y.c; fromRanges
        # belong to the caller item, not to the callee (`to.uri`).
        calls = [
            {
                "to": {
                    "name": "Helper",
                    "detail": "X",
                    "uri": "file:///tmp/mod/Y.c",
                    "selectionRange": rng(8, 4, 8, 10),
                },
                "fromRanges": [rng(4, 8, 4, 14)],
            }
        ]
        self.assertEqual(
            q.format_call_hierarchy_calls("outgoing", self.target_item(), calls),
            [
                "outgoing calls for Check (X) /tmp/mod/X.c:3:17:",
                "- Helper (X)  /tmp/mod/Y.c:9:5",
                "    from /tmp/mod/X.c:5:9",
                "--- 1 outgoing calls ---",
            ],
        )

    def test_format_handles_no_calls(self):
        lines = q.format_call_hierarchy_calls("incoming", self.target_item(), None)
        self.assertEqual(
            lines,
            [
                "incoming calls for Check (X) /tmp/mod/X.c:3:17:",
                "--- 0 incoming calls ---",
            ],
        )

    def test_format_counts_only_formatted_items(self):
        calls = [
            {
                "from": {
                    "name": "Start",
                    "uri": "file:///tmp/mod/Y.c",
                    "selectionRange": rng(0, 9, 0, 14),
                },
                "fromRanges": [rng(4, 8, 4, 13)],
            },
            "not a dict",
            {},
            {"from": "not a dict"},
            {"from": {"uri": "file:///tmp/mod/Z.c"}},
            {"from": {"name": "NoUri"}},
        ]
        lines = q.format_call_hierarchy_calls(
            "incoming", self.target_item(), calls
        )
        self.assertEqual(lines[-1], "--- 1 incoming calls ---")
        self.assertEqual(len([line for line in lines if line.startswith("- ")]), 1)


class TestCallHierarchyHumanOutput(unittest.TestCase):
    def target_item(self):
        return {
            "name": "Check",
            "detail": "X",
            "uri": "file:///tmp/mod/X.c",
            "range": rng(2, 4, 6, 5),
            "selectionRange": rng(2, 16, 2, 21),
        }

    def render(self, resp):
        out = io.StringIO()
        err = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            q.render_human(None, resp)
        return out.getvalue(), err.getvalue()

    def test_render_empty_prepare(self):
        resp = {
            "cmd": "incoming-calls",
            "ok": True,
            "result": None,
            "_prepare_empty": True,
        }
        stdout, _stderr = self.render(resp)
        self.assertIn("(no call hierarchy item found)", stdout)
        self.assertNotIn("incoming calls", stdout)

    def test_render_empty_calls_list(self):
        for cmd, label in (
            ("incoming-calls", "incoming"),
            ("outgoing-calls", "outgoing"),
        ):
            resp = {
                "cmd": cmd,
                "ok": True,
                "result": [],
                "_call_item": self.target_item(),
            }
            stdout, _stderr = self.render(resp)
            self.assertIn(
                f"{label} calls for Check (X) /tmp/mod/X.c:3:17:", stdout
            )
            self.assertIn(f"(no {label} calls found)", stdout)
            self.assertIn(f"--- 0 {label} calls ---", stdout)


class TestCallHierarchyFollowDeclaration(unittest.TestCase):
    def make_session(self, root, uri, text):
        item = {
            "name": "Process",
            "detail": None,
            "uri": uri,
            "range": rng(0, 0, 3, 1),
            "selectionRange": rng(0, 5, 0, 12),
            "data": {"identity": "g:Process", "line": 1},
        }
        incoming = [{"from": item, "fromRanges": [rng(0, 5, 0, 12)]}]
        outgoing = [{"to": item, "fromRanges": [rng(0, 5, 0, 12)]}]

        class FakeSession:
            def __init__(self):
                self.root = root
                self.texts = {uri: text}
                self.requests = []

            def open_file(self, path):
                return uri

            def request_document_symbols(self, doc_uri):
                return (
                    [sym("Process", 12, rng(0, 0, 0, 20), rng(0, 5, 0, 12))],
                    None,
                    None,
                )

            def request_result(self, method, params, timeout=60.0):
                self.requests.append((method, params))
                if method == "textDocument/prepareCallHierarchy":
                    return ([item], None, None)
                if method == "callHierarchy/incomingCalls":
                    return (incoming, None, None)
                if method == "callHierarchy/outgoingCalls":
                    return (outgoing, None, None)
                return (None, f"unexpected method {method}", "rpc")

        return FakeSession()

    def test_follow_declaration_incoming_and_outgoing(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "Test.c"
            text = "bool Process(int x)\n{\n    return true;\n}\n"
            source.write_text(text, encoding="utf-8")
            uri = source.as_uri()
            for cmd, method in (
                ("incoming-calls", "callHierarchy/incomingCalls"),
                ("outgoing-calls", "callHierarchy/outgoingCalls"),
            ):
                session = self.make_session(root, uri, text)
                resp = q.execute_command(
                    session,
                    cmd,
                    file_spec="Test.c",
                    line=1,
                    col=3,
                    follow_declaration=True,
                )
                self.assertTrue(resp["ok"], resp)
                self.assertIn(
                    "inside declaration signature of 'Process'", resp["hint"]
                )
                # `followed_from` is the originally requested position (col 3).
                self.assertEqual(resp["followed_from"], {"line": 1, "col": 3})
                prepare = [
                    params
                    for method_name, params in session.requests
                    if method_name == "textDocument/prepareCallHierarchy"
                ]
                self.assertEqual(len(prepare), 1)
                # Followed from `bool` (col 3) to `Process` (line 1, col 6)
                # -> LSP 0-based position {line: 0, character: 5}.
                self.assertEqual(
                    prepare[0]["position"], {"line": 0, "character": 5}
                )
                self.assertTrue(
                    any(name == method for name, _ in session.requests)
                )
                out = q.json_response(resp)
                self.assertTrue(out["ok"])
                self.assertEqual(out["result"], resp["result"])
                self.assertNotIn("_call_item", out)
                self.assertNotIn("_prepare_empty", out)
                self.assertEqual(
                    out["followed_from"], {"line": 1, "col": 3}
                )

    def test_execute_command_empty_prepare_and_empty_calls(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            source = root / "Test.c"
            text = "bool Process(int x)\n{\n    return true;\n}\n"
            source.write_text(text, encoding="utf-8")
            uri = source.as_uri()
            item = {
                "name": "Process",
                "detail": None,
                "uri": uri,
                "range": rng(0, 0, 3, 1),
                "selectionRange": rng(0, 5, 0, 12),
                "data": {"identity": "g:Process", "line": 1},
            }

            class FakeSession:
                def __init__(self, prepare_items, calls):
                    self.root = root
                    self.texts = {uri: text}
                    self.prepare_items = prepare_items
                    self.calls = calls
                    self.requests = []

                def open_file(self, path):
                    return uri

                def request_document_symbols(self, doc_uri):
                    return ([], None, None)

                def request_result(self, method, params, timeout=60.0):
                    self.requests.append((method, params))
                    if method == "textDocument/prepareCallHierarchy":
                        return (self.prepare_items, None, None)
                    if method in (
                        "callHierarchy/incomingCalls",
                        "callHierarchy/outgoingCalls",
                    ):
                        return (self.calls, None, None)
                    return (None, f"unexpected method {method}", "rpc")

            for cmd, expected_method in (
                ("incoming-calls", "callHierarchy/incomingCalls"),
                ("outgoing-calls", "callHierarchy/outgoingCalls"),
            ):
                session = FakeSession([], [])
                resp = q.execute_command(
                    session, cmd, file_spec="Test.c", line=1, col=1
                )
                self.assertTrue(resp["ok"], resp)
                self.assertIsNone(resp["result"])
                self.assertTrue(resp.get("_prepare_empty"))
                self.assertEqual(
                    [name for name, _ in session.requests],
                    ["textDocument/prepareCallHierarchy"],
                )
                out = q.json_response(resp)
                self.assertTrue(out["ok"])
                self.assertIsNone(out["result"])
                self.assertNotIn("_prepare_empty", out)

                session = FakeSession([item], [])
                resp = q.execute_command(
                    session, cmd, file_spec="Test.c", line=1, col=1
                )
                self.assertTrue(resp["ok"], resp)
                self.assertEqual(resp["result"], [])
                self.assertNotIn("_prepare_empty", resp)
                self.assertEqual(
                    [name for name, _ in session.requests],
                    ["textDocument/prepareCallHierarchy", expected_method],
                )


class TestJsonAndBatchValidation(unittest.TestCase):
    def test_json_response_filters_internal_and_keeps_optional_fields(self):
        resp = {
            "cmd": "references",
            "ok": True,
            "result": [],
            "hint": None,
            "count": 0,
            "files": [],
            "enclosing": [None],
            "_uri": "file:///x.c",
            "_total_edits": 3,
            "_workspace_edit": {},
        }
        out = q.json_response(resp)
        self.assertEqual(out["cmd"], "references")
        self.assertTrue(out["ok"])
        self.assertIn("result", out)
        self.assertIn("count", out)
        self.assertIn("files", out)
        self.assertIn("enclosing", out)
        self.assertNotIn("hint", out)
        self.assertNotIn("_uri", out)
        self.assertNotIn("_total_edits", out)
        self.assertNotIn("_workspace_edit", out)

    def test_json_response_error_omits_result(self):
        out = q.json_response({"cmd": "hover", "ok": False, "error": "boom"})
        self.assertFalse(out["ok"])
        self.assertEqual(out["error"], "boom")
        self.assertNotIn("result", out)

    def test_workspace_edit_changes_merges_document_changes(self):
        res = {
            "changes": {"file:///a.c": [{"newText": "x"}]},
            "documentChanges": [
                {
                    "textDocument": {"uri": "file:///a.c"},
                    "edits": [{"newText": "y"}],
                },
                {
                    "textDocument": {"uri": "file:///b.c"},
                    "edits": [{"newText": "z"}],
                },
            ],
        }
        changes = q.workspace_edit_changes(res)
        self.assertEqual(len(changes["file:///a.c"]), 2)
        self.assertEqual(len(changes["file:///b.c"]), 1)

    def test_validate_batch_request(self):
        req = {
            "id": 1,
            "cmd": "references",
            "file": "a.c",
            "line": 1,
            "col": 2,
            "enclosing": True,
            "files": False,
            "count": False,
        }
        self.assertIs(q.validate_batch_request(req), req)
        with self.assertRaises(q.CommandError) as ctx:
            q.validate_batch_request({"cmd": "hover", "extra": 1})
        self.assertIn("unknown field 'extra'", str(ctx.exception))
        with self.assertRaises(q.CommandError) as ctx:
            q.validate_batch_request({"cmd": "hover", "line": "1"})
        self.assertIn("'line' must be an integer", str(ctx.exception))
        with self.assertRaises(q.CommandError) as ctx:
            q.validate_batch_request({"cmd": "references", "files": True, "count": True})
        self.assertIn("mutually exclusive", str(ctx.exception))
        with self.assertRaises(q.CommandError):
            q.validate_batch_request({"id": 1})
        call_req = {
            "id": "c1",
            "cmd": "incoming-calls",
            "file": "a.c",
            "line": 3,
            "col": 10,
            "follow_declaration": True,
        }
        self.assertIs(q.validate_batch_request(call_req), call_req)


if __name__ == "__main__":
    unittest.main()
