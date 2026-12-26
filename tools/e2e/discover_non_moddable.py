#!/usr/bin/env python3
"""Empirically discover Enforce classes that cannot be `modded` (DayZ 1.30).

Strategy: extract vanilla classes from 3_Game/4_World/5_Mission, subtract classes
already `modded` by working mods, compile temporary test mods with
`modded class X {}` in isolated DayZServer processes (static startup batching,
batch size 10 by default), then re-test every failed-batch class individually in
fresh servers. No inference from subsequent compiler errors/cascades.

Usage:
  python3 tools/e2e/discover_non_moddable.py --selftest
  python3 tools/e2e/discover_non_moddable.py --heuristic --workers 6 --batch-size 10
  python3 tools/e2e/discover_non_moddable.py --workers 6 --batch-size 10

Outputs go to --out (default /tmp/opencode/nonmoddable-sweep/<timestamp>):
results.jsonl, progress.log, summary.json, logs/ for failed/selftest attempts.
Read-only for vanilla/mod repos; isolated ports/profiles; never touches server 2302.
"""

from __future__ import annotations

import argparse
import json
from collections import deque
import os
import queue
import re
import resource
import shutil
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
from pathlib import Path

DEFAULT_DAYZ_SERVER = Path("/mnt/deep-space/Steam/steamapps/common/DayZServer")
DEFAULT_SCRIPTS = Path(
    "/mnt/deep-space/Steam/steamapps/compatdata/830640/pfx/drive_c/users/steamuser/"
    "Documents/DayZ Projects/scripts"
)
DEFAULT_MOD_ROOTS = [
    Path("/home/devalio/dayz/Work/DayZ-Expansion-Scripts"),
    Path("/home/devalio/dayz/Work/DayZ-CommunityFramework"),
    Path("/home/devalio/dayz/Work/DayZ-CommunityOnlineTools"),
    Path("/home/devalio/dayz/Work/dayz-devaliada/src/mods"),
    Path("/home/devalio/dayz/Work/dayz-devaliada-exp/src/mods"),
    Path("/home/devalio/dayz/Work/botorama/src"),
]
MODULES = {"3_game": "3_Game", "4_world": "4_World", "5_mission": "5_Mission"}
MODULE_ORDER = ["3_Game", "4_World", "5_Mission"]
PBO_PREFIX = "nonmodbatch"

RT = Path(
    "/home/devalio/.local/share/Steam/steamapps/common/SteamLinuxRuntime_4/_v2-entry-point"
)
PROTON = Path("/home/devalio/.local/share/Steam/steamapps/common/Proton Hotfix/proton")
ADDON_BUILDER = Path(
    "/mnt/deep-space/Steam/steamapps/common/DayZ Tools/Bin/AddonBuilder/AddonBuilder.exe"
)
AB_ENV = {
    "STEAM_COMPAT_CLIENT_INSTALL_PATH": "/home/devalio/.local/share/Steam",
    "STEAM_COMPAT_DATA_PATH": "/mnt/deep-space/Steam/steamapps/compatdata/830640",
    "STEAM_COMPAT_INSTALL_PATH": "/mnt/deep-space/Steam/steamapps/common/DayZ Tools",
    "STEAM_COMPAT_LIBRARY_PATHS": "/home/devalio/.local/share/Steam/steamapps:/mnt/deep-space/Steam/steamapps",
    "STEAM_COMPAT_MOUNTS": "/home/devalio/.local/share/Steam/steamapps/common/Steamworks Shared:"
    "/home/devalio/.local/share/Steam/steamapps/common/Proton Hotfix:"
    "/home/devalio/.local/share/Steam/steamapps/common/SteamLinuxRuntime_4",
    "STEAM_COMPAT_TOOL_PATHS": "/home/devalio/.local/share/Steam/steamapps/common/Proton Hotfix:"
    "/home/devalio/.local/share/Steam/steamapps/common/SteamLinuxRuntime_4",
    "SteamAppId": "830640",
    "SteamGameId": "830640",
}

FAIL_RE = re.compile(
    r"Engine class '[^']+' cannot be modded"
    r"|Can't compile \"[^\"]+\" script module!"
    r"|SCRIPT\s+\(E\): @\"nonmodbatch/"
    r"|Failed to load entities script!"
)


def log_line(path: Path, line: str) -> None:
    with path.open("a", encoding="utf-8") as fh:
        fh.write(line.rstrip("\n") + "\n")


def mask_comments_and_strings(text: str) -> str:
    """Replace comment/string contents with spaces, preserving newlines."""
    out = list(text)
    i = 0
    n = len(text)
    state = "normal"
    while i < n:
        c = text[i]
        nxt = text[i + 1] if i + 1 < n else ""
        if state == "normal":
            if c == "/" and nxt == "/":
                out[i] = out[i + 1] = " "
                state = "line"
                i += 2
                continue
            if c == "/" and nxt == "*":
                out[i] = out[i + 1] = " "
                state = "block"
                i += 2
                continue
            if c == '"':
                out[i] = " "
                state = "string"
                i += 1
                continue
            i += 1
        elif state == "line":
            if c == "\n":
                state = "normal"
            else:
                out[i] = " "
            i += 1
        elif state == "block":
            if c == "*" and nxt == "/":
                out[i] = out[i + 1] = " "
                state = "normal"
                i += 2
                continue
            if c != "\n":
                out[i] = " "
            i += 1
        else:  # string
            if c == "\\" and i + 1 < n:
                out[i] = " "
                if text[i + 1] != "\n":
                    out[i + 1] = " "
                i += 2
                continue
            if c == '"':
                out[i] = " "
                state = "normal"
            elif c != "\n":
                out[i] = " "
            i += 1
    return "".join(out)


CLASS_RE = re.compile(
    r"(?m)^[ \t]*(modded\s+)?class\s+([A-Za-z_]\w*)([^;{}]*?)\{", re.S
)


def template_suffix(header_rest: str) -> str:
    rest = header_rest.strip()
    if not rest.startswith("<"):
        return ""
    depth = 0
    for idx, ch in enumerate(rest):
        if ch == "<":
            depth += 1
        elif ch == ">":
            depth -= 1
            if depth == 0:
                return re.sub(r"\s+", " ", rest[: idx + 1]).strip()
    return ""


def extract_vanilla_classes(root: Path):
    classes = []
    for path in sorted(root.rglob("*.c")):
        try:
            rel = path.relative_to(root)
        except ValueError:
            continue
        module = None
        for part in rel.parts:
            key = part.lower()
            if key in MODULES:
                module = MODULES[key]
                break
        if module is None:
            continue
        try:
            raw = path.read_text(errors="replace")
        except OSError:
            continue
        masked = mask_comments_and_strings(raw)
        for m in CLASS_RE.finditer(masked):
            if m.group(1):
                continue
            name = m.group(2)
            header_rest = m.group(3)
            brace = m.end() - 1
            depth = 0
            end = brace
            for j in range(brace, len(masked)):
                ch = masked[j]
                if ch == "{":
                    depth += 1
                elif ch == "}":
                    depth -= 1
                    if depth == 0:
                        end = j
                        break
            body = masked[brace + 1 : end]
            has_proto = bool(re.search(r"\bproto\b", body))
            has_private_ctor = bool(
                re.search(
                    r"\bprivate\s+void\s+~?" + re.escape(name) + r"\s*\(", body
                )
            )
            classes.append(
                {
                    "name": name,
                    "module": module,
                    "template": template_suffix(header_rest),
                    "heuristic": has_proto or has_private_ctor,
                    "has_proto": has_proto,
                    "has_private_ctor": has_private_ctor,
                    "path": str(rel),
                }
            )
    return classes


MODDED_RE = re.compile(r"(?m)^[ \t]*modded\s+class\s+([A-Za-z_]\w*)")


def extract_known_modded(roots):
    names = set()
    for root in roots:
        if not root.exists():
            continue
        for path in root.rglob("*.c"):
            try:
                raw = path.read_text(errors="replace")
            except OSError:
                continue
            masked = mask_comments_and_strings(raw)
            for m in MODDED_RE.finditer(masked):
                names.add(m.group(1))
    return names


def win_path(p: Path) -> str:
    return "Z:" + str(p.resolve()).replace("/", "\\")


def build_template_pbo(workdir: Path, dayz_server: Path) -> dict:
    """Build a template PBO once (AddonBuilder), keeping config.bin + prefix."""
    src = workdir / "template_src" / PBO_PREFIX
    for mod in MODULE_ORDER:
        mod_dir = src / mod
        mod_dir.mkdir(parents=True, exist_ok=True)
        (mod_dir / f"Batch{mod.replace('_', '')}.c").write_text("// placeholder\n")
    config = f"""class CfgPatches
{{
    class NonModBatch
    {{
        units[] = {{}};
        weapons[] = {{}};
        requiredVersion = 0.1;
        requiredAddons[] = {{"DZ_Data"}};
    }};
}};
class CfgMods
{{
    class NonModBatch
    {{
        dir = "NonModBatch";
        name = "NonModBatch";
        type = "mod";
        dependencies[] = {{}};
        class defs
        {{
            class gameScriptModule {{ value = ""; files[] = {{"{PBO_PREFIX}/3_Game"}}; }};
            class worldScriptModule {{ value = ""; files[] = {{"{PBO_PREFIX}/4_World"}}; }};
            class missionScriptModule {{ value = ""; files[] = {{"{PBO_PREFIX}/5_Mission"}}; }};
        }};
    }};
}};
"""
    (src / "config.cpp").write_text(config)
    include = workdir / "include.lst"
    include.write_text("*.c;\n")
    dest_mod = workdir / "template_mod"
    dest = dest_mod / "Addons"
    dest.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env.update(AB_ENV)
    cmd = [
        str(RT),
        "--verb=waitforexitandrun",
        "--",
        str(PROTON),
        "waitforexitandrun",
        str(ADDON_BUILDER),
        win_path(src),
        win_path(dest),
        f"-prefix={PBO_PREFIX}",
        "-clear",
        f"-include={win_path(include)}",
    ]
    log_path = workdir / "addonbuilder.log"
    with log_path.open("wb") as log:
        proc = subprocess.run(cmd, env=env, stdout=log, stderr=subprocess.STDOUT, timeout=300)
    pbo_path = dest / f"{PBO_PREFIX}.pbo"
    if proc.returncode != 0 or not pbo_path.exists():
        raise RuntimeError(
            f"AddonBuilder failed (exit {proc.returncode}), see {log_path}"
        )
    # Keep template PBO outside Addons of real mods.
    tpl = workdir / "template.pbo"
    shutil.copy2(pbo_path, tpl)
    data = tpl.read_bytes()
    prefix, entries, datas = parse_pbo(data)
    if "config.bin" not in datas:
        raise RuntimeError("template PBO has no config.bin")
    return {
        "prefix": prefix,
        "timestamp": entries[0][2] if entries else 0,
        "config_bin": datas["config.bin"],
    }


def parse_pbo(data: bytes):
    if data[:5] != b"\x00sreV":
        raise ValueError("unexpected PBO header")
    pos = 21
    prefix = bytearray(data[:pos])
    while True:
        end = data.index(0, pos)
        key = data[pos:end]
        pos = end + 1
        prefix += key + b"\0"
        if not key:
            break
        end = data.index(0, pos)
        val = data[pos:end]
        pos = end + 1
        prefix += val + b"\0"
    entries = []
    while True:
        end = data.index(0, pos)
        name = data[pos:end]
        pos = end + 1
        if not name:
            pos += 20
            break
        meta = data[pos : pos + 20]
        pos += 20
        _method, _orig, _res, ts, size = struct.unpack("<IIIII", meta)
        entries.append((name.decode("latin1"), size, ts))
    datas = {}
    for name, size, _ts in entries:
        datas[name] = data[pos : pos + size]
        pos += size
    return bytes(prefix), entries, datas


def make_pbo(template: dict, classes) -> bytes:
    out = bytearray(template["prefix"])
    by_mod = {}
    for cls in classes:
        mod = cls["module"]
        decl = f"modded class {cls['name']}{cls['template']}\n{{\n}}\n"
        by_mod.setdefault(mod, []).append(decl)
    files = []
    for mod in MODULE_ORDER:
        if mod in by_mod:
            name = f"{mod}\\Batch{mod.replace('_', '')}.c"
            files.append((name, "".join(by_mod[mod]).encode("utf-8")))
    files.append(("config.bin", template["config_bin"]))
    for name, data in files:
        out += name.encode("latin1") + b"\0"
        out += b"\0" * 12
        out += struct.pack("<I", template["timestamp"])
        out += struct.pack("<I", len(data))
    out += b"\0" * 21
    for _name, data in files:
        out += data
    return bytes(out)


def patch_server_cfg(src: Path, dst: Path, instance_id: int, shard: str) -> None:
    text = src.read_text(errors="replace")
    text = re.sub(
        r"verifySignatures\s*=\s*[^;]+;", "verifySignatures = 0;", text, flags=re.I
    )
    text = re.sub(
        r"instanceId\s*=\s*\d+\s*;", f"instanceId = {instance_id};", text, flags=re.I
    )
    text = re.sub(
        r'shardId\s*=\s*"[^"]*"\s*;', f'shardId = "{shard}";', text, flags=re.I
    )
    text = re.sub(r"maxPlayers\s*=\s*\d+\s*;", "maxPlayers = 1;", text, flags=re.I)
    text = re.sub(
        r'template\s*=\s*"[^"]*"\s*;',
        'template="dayzOffline.chernarusplus";',
        text,
        flags=re.I,
    )
    dst.write_text(text)


def free_ports(base: int, count: int):
    ports = []
    port = base
    while len(ports) < count and port < base + 200:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            s.bind(("0.0.0.0", port))
        except OSError:
            port += 1
            continue
        finally:
            s.close()
        ports.append(port)
        port += 1
    if len(ports) < count:
        raise RuntimeError("could not find free UDP ports")
    return ports


class WorkerSlot:
    def __init__(self, idx: int, workdir: Path, dayz_server: Path, cfg_template: Path, port: int):
        self.idx = idx
        self.workdir = workdir / f"worker_{idx}"
        self.workdir.mkdir(parents=True, exist_ok=True)
        self.profiles = self.workdir / "profiles"
        self.profiles.mkdir(parents=True, exist_ok=True)
        self.mod_name = f"@NMTmp{os.getpid()}_{idx}"
        self.mod_dir = self.workdir / self.mod_name
        (self.mod_dir / "Addons").mkdir(parents=True, exist_ok=True)
        self.pbo_path = self.mod_dir / "Addons" / f"{PBO_PREFIX}.pbo"
        self.symlink = dayz_server / self.mod_name
        if self.symlink.exists() or self.symlink.is_symlink():
            self.symlink.unlink()
        self.symlink.symlink_to(self.mod_dir)
        self.port = port
        self.cfg = self.workdir / "server.cfg"
        patch_server_cfg(cfg_template, self.cfg, 90 + idx, f"nmod{idx:02d}")
        self.server_out = self.workdir / "last_server.out"
        self.active_proc = None

    def cleanup(self):
        if self.active_proc is not None:
            try:
                os.killpg(os.getpgid(self.active_proc.pid), signal.SIGKILL)
            except Exception:
                pass
            try:
                self.active_proc.wait(timeout=3)
            except Exception:
                pass
            self.active_proc = None
        try:
            if self.symlink.is_symlink():
                self.symlink.unlink()
        except Exception:
            pass


def _disable_core():
    try:
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    except Exception:
        pass


class ProbeRunner:
    def __init__(
        self,
        workdir: Path,
        dayz_server: Path,
        slots,
        template_pbo: dict,
        batch_size: int,
        out_dir: Path,
        log,
        keep_all_logs=False,
    ):
        self.workdir = workdir
        self.dayz_server = dayz_server
        self.slots = slots
        self.template_pbo = template_pbo
        self.batch_size = batch_size
        self.out_dir = out_dir
        self.log = log
        self.keep_all_logs = keep_all_logs
        self.logs_dir = out_dir / "logs"
        self.logs_dir.mkdir(parents=True, exist_ok=True)

    def run_one(self, slot: WorkerSlot, attempt_id: str, classes, keep_log: bool):
        t0 = time.monotonic()
        pbo = make_pbo(self.template_pbo, classes)
        slot.pbo_path.write_bytes(pbo)
        needs_mission = any(c["module"] == "5_Mission" for c in classes)
        success_marker = "Module: Mission; loaded" if needs_mission else "Module: World; loaded"
        timeout = 60.0 if needs_mission else 40.0
        if slot.server_out.exists():
            slot.server_out.unlink()
        with slot.server_out.open("wb") as out_fh:
            proc = subprocess.Popen(
                [
                    "./DayZServer",
                    "-cpuCount=2",
                    f"-config={slot.cfg}",
                    f"-profiles={slot.profiles}",
                    f"-mod={slot.mod_name}",
                    "-doLogs",
                    "-adminlog",
                    f"-port={slot.port}",
                ],
                cwd=str(self.dayz_server),
                stdout=out_fh,
                stderr=subprocess.STDOUT,
                stdin=subprocess.DEVNULL,
                start_new_session=True,
                preexec_fn=_disable_core,
            )
        slot.active_proc = proc
        status = None
        text = ""
        error_line = ""
        try:
            deadline = time.monotonic() + timeout
            while True:
                time.sleep(0.25)
                try:
                    text = slot.server_out.read_text(errors="replace")
                except OSError:
                    text = ""
                if success_marker in text:
                    status = "ok"
                    break
                fm = FAIL_RE.search(text)
                if fm:
                    status = "fail"
                    for line in text.splitlines():
                        if "Engine class '" in line or "Can't compile" in line or "@\"nonmodbatch/" in line:
                            error_line = line.strip()
                            break
                    break
                if proc.poll() is not None:
                    status = "fail"
                    error_line = f"process_exit={proc.returncode}"
                    break
                if time.monotonic() >= deadline:
                    status = "timeout"
                    error_line = f"timeout after {timeout:.0f}s"
                    break
        finally:
            try:
                os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
            except Exception:
                pass
            try:
                proc.wait(timeout=5)
            except Exception:
                pass
            slot.active_proc = None
        duration = round(time.monotonic() - t0, 2)
        log_path = None
        if self.keep_all_logs or keep_log or status != "ok":
            safe = re.sub(r"[^A-Za-z0-9_.-]", "_", attempt_id)
            log_path = self.logs_dir / f"{safe}.log"
            try:
                log_path.write_text(text, encoding="utf-8")
            except OSError:
                log_path = None
        return {
            "id": attempt_id,
            "classes": classes,
            "status": status,
            "duration": duration,
            "error": error_line,
            "needs_mission": needs_mission,
            "log": str(log_path) if log_path else None,
            "worker": slot.idx,
            "_text": text,
        }

    def run_parallel(self, tasks, phase: str, progress_every: int = 25):
        results = []
        lock = threading.Lock()
        task_q = queue.Queue()
        for t in tasks:
            task_q.put(t)
        done_count = {"n": 0}
        total = len(tasks)

        def worker_fn(slot: WorkerSlot):
            while True:
                task = task_q.get()
                if task is None:
                    task_q.task_done()
                    return
                try:
                    res = self.run_one(
                        slot,
                        task["id"],
                        task["classes"],
                        keep_log=task.get("keep_log", False),
                    )
                    res["phase"] = phase
                    with lock:
                        results.append(res)
                        self.record_result(res)
                        done_count["n"] += 1
                        n = done_count["n"]
                        if n == 1 or n % progress_every == 0 or n == total:
                            log_line(
                                self.log,
                                f"{phase}: {n}/{total} done (last {res['id']} {res['status']} {res['duration']}s)",
                            )
                finally:
                    task_q.task_done()

        threads = [
            threading.Thread(target=worker_fn, args=(slot,), daemon=True)
            for slot in self.slots
        ]
        for th in threads:
            th.start()
        for _ in self.slots:
            task_q.put(None)
        for th in threads:
            th.join()
        return results

    def classify_individual(self, res, cls):
        if res.get("status") == "ok":
            return "moddable"
        if res.get("status") == "fail":
            m = re.search(r"Engine class '([^']+)' cannot be modded", res.get("_text", ""))
            if m and m.group(1) == cls["name"]:
                return "non_moddable"
        return "other_error"

    def run_adaptive(
        self,
        initial_classes,
        window_size=30,
        disable_bad_rate=0.5,
        enable_bad_rate=0.15,
        min_disable_samples=10,
        min_enable_samples=20,
    ):
        """Adaptive scheduler: batch10 when recent bad rate is low, individual when high.

        Every successful batch clears all its classes; every failed batch pushes its
        classes to a priority individual-retry queue. A sliding window of per-class
        outcomes controls switching with hysteresis.
        """
        pending = deque(sorted(initial_classes, key=lambda c: (MODULE_ORDER.index(c["module"]), c["name"], c.get("template", ""))))
        retry = deque()
        window = deque(maxlen=window_size)
        batch_enabled = True
        mode_history = []
        non_moddable = []
        other_errors = []
        class_results = []
        counts = {"moddable": 0, "non_moddable": 0, "other_error": 0}
        stats = {"batches": 0, "individuals": 0, "batch_ok": 0, "batch_fail": 0}
        total = len(pending)
        classes_done = 0
        completed_keys = set()
        task_q = queue.Queue()
        result_q = queue.Queue()
        class_file = self.out_dir / "class_results.jsonl"
        class_file.write_text("", encoding="utf-8")

        def worker(slot: WorkerSlot):
            while True:
                job = task_q.get()
                if job is None:
                    task_q.task_done()
                    return
                try:
                    res = self.run_one(slot, job["id"], job["classes"], keep_log=job.get("keep_log", False))
                except Exception as exc:  # pragma: no cover - defensive
                    res = {
                        "id": job["id"],
                        "classes": job["classes"],
                        "status": "error",
                        "duration": 0.0,
                        "error": repr(exc),
                        "needs_mission": False,
                        "log": None,
                        "worker": slot.idx,
                        "_text": "",
                    }
                result_q.put((job, res))
                task_q.task_done()

        threads = [threading.Thread(target=worker, args=(slot,), daemon=True) for slot in self.slots]

        def add_class_result(cls, result, source, res):
            key = class_key(cls)
            if key in completed_keys:
                return
            completed_keys.add(key)
            rec = {
                "name": cls["name"],
                "module": cls["module"],
                "template": cls.get("template", ""),
                "result": result,
                "source": source,
                "attempt_id": res.get("id"),
                "error": res.get("error", "") if result != "moddable" else "",
                "log": res.get("log") if result != "moddable" else None,
            }
            class_results.append(rec)
            with class_file.open("a", encoding="utf-8") as fh:
                fh.write(json.dumps(rec, ensure_ascii=False) + "\n")
            counts[result] += 1
            if result == "non_moddable":
                non_moddable.append(cls)
            elif result == "other_error":
                other_errors.append(
                    {
                        "name": cls["name"],
                        "module": cls["module"],
                        "template": cls.get("template", ""),
                        "status": res.get("status"),
                        "error": res.get("error", ""),
                        "log": res.get("log"),
                    }
                )

        def log_mode(action, reason, bad_rate):
            entry = {
                "class_done": classes_done,
                "action": action,
                "reason": reason,
                "bad_rate": round(bad_rate, 3),
                "window": len(window),
            }
            mode_history.append(entry)
            msg = (
                f"mode: {action} at classes_done={classes_done} "
                f"(bad_rate={bad_rate:.3f} over last {len(window)} {reason})"
            )
            print(msg, flush=True)
            log_line(self.log, msg)

        last_progress_bucket = 0
        try:
            for th in threads:
                th.start()
            in_flight = 0
            avail = len(self.slots)
            while True:
                while avail > 0:
                    job = None
                    if retry:
                        cls = retry.popleft()
                        stats["individuals"] += 1
                        job = {
                            "kind": "individual",
                            "id": f"ind_{stats['individuals']:05d}",
                            "classes": [cls],
                            "keep_log": False,
                        }
                    elif pending:
                        if batch_enabled and len(pending) >= 2:
                            n = min(self.batch_size, len(pending))
                            classes = [pending.popleft() for _ in range(n)]
                            stats["batches"] += 1
                            job = {
                                "kind": "batch",
                                "id": f"batch_{stats['batches']:05d}",
                                "classes": classes,
                                "keep_log": False,
                            }
                        else:
                            cls = pending.popleft()
                            stats["individuals"] += 1
                            job = {
                                "kind": "individual",
                                "id": f"ind_{stats['individuals']:05d}",
                                "classes": [cls],
                                "keep_log": False,
                            }
                    if job is None:
                        break
                    task_q.put(job)
                    in_flight += 1
                    avail -= 1
                if in_flight == 0:
                    if not pending and not retry:
                        break
                    continue
                job, res = result_q.get()
                in_flight -= 1
                avail += 1
                classes = job["classes"]
                if job["kind"] == "batch":
                    self.record_result({**res, "phase": "batch"})
                    if res["status"] == "ok":
                        stats["batch_ok"] += 1
                        for cls in classes:
                            add_class_result(cls, "moddable", "batch", res)
                            window.append(False)
                            classes_done += 1
                    else:
                        stats["batch_fail"] += 1
                        retry.extend(classes)
                else:
                    self.record_result({**res, "phase": "individual"})
                    cls = classes[0]
                    result = self.classify_individual(res, cls)
                    add_class_result(cls, result, "individual", res)
                    window.append(result != "moddable")
                    classes_done += 1

                if len(window) > 0:
                    bad_rate = sum(window) / len(window)
                    if (
                        batch_enabled
                        and len(window) >= min_disable_samples
                        and bad_rate >= disable_bad_rate
                    ):
                        batch_enabled = False
                        log_mode("batch10 -> individual", "disable", bad_rate)
                    elif (
                        not batch_enabled
                        and len(window) >= min_enable_samples
                        and bad_rate <= enable_bad_rate
                    ):
                        batch_enabled = True
                        log_mode("individual -> batch10", "enable", bad_rate)

                bucket = classes_done // 100
                if classes_done > 0 and (classes_done == total or bucket > last_progress_bucket):
                    last_progress_bucket = bucket
                    msg = (
                        f"adaptive progress: {classes_done}/{total} classes, "
                        f"counts={dict(counts)}, retry_q={len(retry)}, "
                        f"mode={'batch10' if batch_enabled else 'individual'}"
                    )
                    log_line(self.log, msg)
                    print(msg, flush=True)
        finally:
            for _ in self.slots:
                task_q.put(None)
            for th in threads:
                th.join(timeout=10)

        non_moddable.sort(key=lambda c: (c["module"], c["name"]))
        return {
            "tested": total,
            "counts": counts,
            "batches_submitted": stats["batches"],
            "batch_ok": stats["batch_ok"],
            "batch_fail": stats["batch_fail"],
            "individual_submitted": stats["individuals"],
            "mode_transitions": mode_history,
            "final_mode": "batch10" if batch_enabled else "individual",
            "final_bad_rate": round(sum(window) / len(window), 3) if window else None,
            "non_moddable": non_moddable,
            "other_errors": other_errors,
            "class_results": class_results,
        }

    def record_result(self, res):
        rec = {k: v for k, v in res.items() if k != "_text"}
        with (self.out_dir / "results.jsonl").open("a", encoding="utf-8") as fh:
            fh.write(json.dumps(rec, ensure_ascii=False) + "\n")


def run_selftest(runner: ProbeRunner, all_classes, known_modded, log_path: Path):
    print("=== SELFTEST ===")
    # Pick known moddable classes from real mods, ideally covering all three modules.
    known_entries = [
        c for c in all_classes if c["name"] in known_modded and not c["template"]
    ]
    chosen = []
    seen_names = set()
    for mod in MODULE_ORDER:
        for c in known_entries:
            if c["module"] == mod and c["name"] not in seen_names:
                chosen.append(c)
                seen_names.add(c["name"])
                break
    for c in known_entries:
        if len(chosen) >= 4:
            break
        if c["name"] not in seen_names:
            chosen.append(c)
            seen_names.add(c["name"])
    weather = next(
        (
            c
            for c in all_classes
            if c["name"] == "WeatherPhenomenon" and c["module"] == "3_Game"
        ),
        None,
    ) or {"name": "WeatherPhenomenon", "module": "3_Game", "template": "", "heuristic": True}
    if len(chosen) < 2:
        print("selftest FAIL: not enough known moddable classes found")
        return False
    slot = runner.slots[0]
    ok_batch = chosen[:4]
    fail_batch = [weather] + chosen[: max(1, min(3, len(chosen)))]
    attempts = [
        ("selftest_batch_ok", ok_batch, "ok"),
        ("selftest_batch_fail", fail_batch, "fail"),
        ("selftest_individual_weather", [weather], "fail"),
        ("selftest_individual_moddable", [chosen[0]], "ok"),
    ]
    passed = True
    for attempt_id, classes, expected in attempts:
        res = runner.run_one(slot, attempt_id, classes, keep_log=True)
        runner.record_result({**res, "phase": "selftest"})
        names = ",".join(f"{c['module']}:{c['name']}" for c in classes)
        print(
            f"[{attempt_id}] status={res['status']} expected={expected} "
            f"duration={res['duration']}s classes={names}"
        )
        if res["error"]:
            print(f"  error: {res['error']}")
        if res["log"]:
            print(f"  log: {res['log']}")
        if res["status"] != expected:
            passed = False
        if attempt_id == "selftest_individual_weather" and res["status"] == "fail":
            if "Engine class 'WeatherPhenomenon' cannot be modded" not in res["_text"]:
                print("  WARNING: expected exact engine-class error text not found")
                for line in res["_text"].splitlines():
                    if "WeatherPhenomenon" in line or "modded" in line or "nonmodbatch" in line:
                        print("   ", line.strip()[:300])
                passed = False
        log_line(
            log_path,
            f"selftest {attempt_id}: status={res['status']} expected={expected} classes={names} error={res['error']} log={res['log']}",
        )
    print(f"=== SELFTEST {'PASS' if passed else 'FAIL'} ===")
    log_line(log_path, f"selftest result: {'PASS' if passed else 'FAIL'}")
    return passed


def class_key(c):
    return (c["name"], c["module"], c.get("template", ""))


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--selftest", action="store_true", help="Validate on known classes only")
    parser.add_argument("--heuristic", action="store_true", help="Only proto/private-ctor heuristic slice")
    parser.add_argument("--adaptive", action="store_true", help="Adaptive scheduler (batch10 <-> individual with hysteresis)")
    parser.add_argument("--skip-heuristic", action="store_true", help="Exclude heuristic classes (already tested)")
    parser.add_argument("--limit", type=int, default=0, help="Only first N sorted candidates (debug)")
    parser.add_argument("--window", type=int, default=30, help="Adaptive outcome window (classes)")
    parser.add_argument("--disable-bad-rate", type=float, default=0.5, help="Disable batch when bad rate >= this")
    parser.add_argument("--enable-bad-rate", type=float, default=0.15, help="Re-enable batch when bad rate <= this")
    parser.add_argument("--workers", type=int, default=6)
    parser.add_argument("--batch-size", type=int, default=10)
    parser.add_argument("--out", type=Path, default=None)
    parser.add_argument("--vanilla-scripts", type=Path, default=DEFAULT_SCRIPTS)
    parser.add_argument("--dayz-server", type=Path, default=DEFAULT_DAYZ_SERVER)
    parser.add_argument("--mod-root", action="append", type=Path, default=None)
    parser.add_argument("--port-base", type=int, default=2060)
    parser.add_argument("--include-core-gamelib", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()

    if args.out is None:
        stamp = time.strftime("%Y%m%d-%H%M%S")
        args.out = Path(f"/tmp/opencode/nonmoddable-sweep/{stamp}")
    args.out.mkdir(parents=True, exist_ok=True)
    log_path = args.out / "progress.log"
    # Reset result file for this run (selftest uses fresh run dir by default).
    (args.out / "results.jsonl").write_text("", encoding="utf-8")
    log_line(log_path, f"started {time.strftime('%Y-%m-%d %H:%M:%S')} args={vars(args)}")

    print("Extracting vanilla classes from", args.vanilla_scripts)
    all_classes = extract_vanilla_classes(args.vanilla_scripts)
    mod_roots = args.mod_root or DEFAULT_MOD_ROOTS
    known_modded = extract_known_modded(mod_roots)
    by_mod = {m: sum(1 for c in all_classes if c["module"] == m) for m in MODULE_ORDER}
    heur = [c for c in all_classes if c["heuristic"]]
    print(
        f"vanilla classes: {len(all_classes)} {by_mod}; heuristic={len(heur)}; "
        f"known_modded={len(known_modded)} (intersection={sum(1 for c in all_classes if c['name'] in known_modded)})"
    )
    log_line(log_path, f"extracted classes={len(all_classes)} {by_mod} heuristic={len(heur)} known_modded={len(known_modded)}")

    # Build template PBO once.
    build_dir = args.out / "build"
    build_dir.mkdir(parents=True, exist_ok=True)
    try:
        template_pbo = build_template_pbo(build_dir, args.dayz_server)
    except Exception as e:
        print("ERROR building template PBO:", e)
        return 2

    cfg_template = args.dayz_server / "bisectDZ-final.cfg"
    if not cfg_template.exists():
        cfg_template = args.dayz_server / "serverDZ.cfg"
    if not cfg_template.exists():
        print("ERROR: server cfg template not found in", args.dayz_server)
        return 2
    ports = free_ports(args.port_base, args.workers)
    slots = [
        WorkerSlot(i, build_dir, args.dayz_server, cfg_template, ports[i])
        for i in range(args.workers)
    ]
    runner = ProbeRunner(
        build_dir, args.dayz_server, slots, template_pbo, args.batch_size, args.out, log_path
    )
    try:
        if args.selftest:
            ok = run_selftest(runner, all_classes, known_modded, log_path)
            return 0 if ok else 1

        if args.skip_heuristic:
            pool = [c for c in all_classes if not c["heuristic"]]
        else:
            pool = heur if args.heuristic else all_classes
        # Dedup by key and subtract known modded names.
        seen = set()
        candidates = []
        skipped_known = 0
        for c in pool:
            k = class_key(c)
            if k in seen:
                continue
            seen.add(k)
            if c["name"] in known_modded:
                skipped_known += 1
                continue
            candidates.append(c)
        candidates.sort(key=lambda c: (MODULE_ORDER.index(c["module"]), c["name"], c["template"]))
        if args.limit and args.limit > 0:
            candidates = candidates[: args.limit]
        print(
            f"candidates for testing: {len(candidates)} (skipped known_modded={skipped_known}, "
            f"batch_size={args.batch_size}, workers={args.workers}, adaptive={args.adaptive}, skip_heuristic={args.skip_heuristic})"
        )
        log_line(
            log_path,
            f"candidates={len(candidates)} skipped_known={skipped_known} heuristic={args.heuristic} adaptive={args.adaptive} skip_heuristic={args.skip_heuristic}",
        )
        if args.adaptive:
            log_line(
                log_path,
                f"adaptive params: window={args.window} disable_bad={args.disable_bad_rate} enable_bad={args.enable_bad_rate}",
            )
            adaptive_res = runner.run_adaptive(
                candidates,
                window_size=args.window,
                disable_bad_rate=args.disable_bad_rate,
                enable_bad_rate=args.enable_bad_rate,
            )
            non_moddable = adaptive_res.pop("non_moddable")
            other_errors = adaptive_res.pop("other_errors")
            adaptive_res.pop("class_results", None)
            non_moddable.sort(key=lambda c: c["name"])
            summary = {
                "adaptive": True,
                "heuristic": args.heuristic,
                "skip_heuristic": args.skip_heuristic,
                "vanilla_classes": len(all_classes),
                "vanilla_by_module": by_mod,
                "heuristic_classes": len(heur),
                "skipped_known_modded": skipped_known,
                "tested": adaptive_res["tested"],
                **adaptive_res,
                "non_moddable_count": len(non_moddable),
                "other_error_count": len(other_errors),
                "non_moddable": [f"{c['module']}:{c['name']}" for c in non_moddable],
                "other_errors": other_errors,
            }
            (args.out / "non_moddable.txt").write_text(
                "\n".join(f"{c['module']}\t{c['name']}" for c in non_moddable) + ("\n" if non_moddable else ""),
                encoding="utf-8",
            )
            (args.out / "summary.json").write_text(
                json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8"
            )
            print("=== RESULT (adaptive) ===")
            concise = {
                k: v
                for k, v in summary.items()
                if k not in ("non_moddable", "other_errors", "mode_transitions")
            }
            print(json.dumps(concise, ensure_ascii=False, indent=2))
            print("mode transitions:")
            for m in summary["mode_transitions"]:
                print(" ", m)
            if other_errors:
                print(f"OTHER ERRORS ({len(other_errors)}), see summary.json / logs/:")
                for oe in other_errors[:20]:
                    print(f"  {oe['module']}:{oe['name']} status={oe['status']} error={oe['error']} log={oe['log']}")
            return 0
        # Batches of N, keep 3_Game/4_World before 5_Mission for faster early markers.
        batches = [candidates[i : i + args.batch_size] for i in range(0, len(candidates), args.batch_size)]
        tasks = []
        for idx, batch in enumerate(batches, 1):
            tasks.append({"id": f"batch_{idx:04d}", "classes": batch, "keep_log": False})
        batch_results = runner.run_parallel(tasks, "batch")
        candidate_classes = []
        seen_c = set()
        for res in batch_results:
            if res["status"] != "ok":
                for c in res["classes"]:
                    k = class_key(c)
                    if k not in seen_c:
                        seen_c.add(k)
                        candidate_classes.append(c)
        candidate_classes.sort(key=lambda c: (MODULE_ORDER.index(c["module"]), c["name"], c["template"]))
        summary = {
            "heuristic": args.heuristic,
            "vanilla_classes": len(all_classes),
            "vanilla_by_module": by_mod,
            "heuristic_classes": len(heur),
            "skipped_known_modded": skipped_known,
            "tested": len(candidates),
            "batches": len(batches),
            "batch_failed_classes": len(candidate_classes),
        }
        print(
            f"batch phase: {len(batches)} batches, ok={sum(1 for r in batch_results if r['status']=='ok')}, "
            f"failed={sum(1 for r in batch_results if r['status']!='ok')}, candidates={len(candidate_classes)}"
        )
        log_line(
            log_path,
            f"batch phase done: batches={len(batches)} failed_classes={len(candidate_classes)}",
        )
        # Individual pass over candidates.
        indiv_tasks = [
            {"id": f"ind_{idx:04d}", "classes": [c], "keep_log": True}
            for idx, c in enumerate(candidate_classes, 1)
        ]
        indiv_results = runner.run_parallel(indiv_tasks, "individual", progress_every=10)
        non_moddable = []
        other_errors = []
        ok_indiv = 0
        for res in indiv_results:
            c = res["classes"][0]
            if res["status"] == "ok":
                ok_indiv += 1
                continue
            engine_err = re.search(r"Engine class '([^']+)' cannot be modded", res["_text"])
            if res["status"] == "fail" and engine_err and engine_err.group(1) == c["name"]:
                non_moddable.append(c)
            else:
                other_errors.append(
                    {
                        "name": c["name"],
                        "module": c["module"],
                        "template": c["template"],
                        "status": res["status"],
                        "error": res["error"],
                        "log": res["log"],
                    }
                )
        non_moddable.sort(key=lambda c: c["name"])
        summary.update(
            {
                "individual_ok": ok_indiv,
                "non_moddable_count": len(non_moddable),
                "other_error_count": len(other_errors),
                "non_moddable": [f"{c['module']}:{c['name']}" for c in non_moddable],
                "other_errors": other_errors,
            }
        )
        (args.out / "non_moddable.txt").write_text(
            "\n".join(f"{c['module']}\t{c['name']}" for c in non_moddable) + ("\n" if non_moddable else ""),
            encoding="utf-8",
        )
        (args.out / "summary.json").write_text(
            json.dumps(summary, ensure_ascii=False, indent=2), encoding="utf-8"
        )
        print("=== RESULT ===")
        print(json.dumps({k: v for k, v in summary.items() if k != "other_errors"}, ensure_ascii=False, indent=2))
        if other_errors:
            print(f"OTHER ERRORS ({len(other_errors)}), see summary.json / logs/:")
            for oe in other_errors[:20]:
                print(f"  {oe['module']}:{oe['name']} status={oe['status']} error={oe['error']} log={oe['log']}")
        return 0
    finally:
        for slot in slots:
            slot.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
