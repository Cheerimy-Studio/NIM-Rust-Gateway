# -*- coding: utf-8 -*-
"""路由导图、评分策略和密码重置输入校验回归。"""
import httpx
import os
import socket
import subprocess
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

def check(value, message):
    assert value, message
    print("PASS", message, flush=True)

def main():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    work = ROOT / "target" / "e2e-tmp"
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ngw-routing-", dir=work) as tmp:
        env = {**os.environ, "NGW_DATA_DIR": tmp, "NGW_ADMIN_PASSWORD": "routing-admin-pass"}
        default = ROOT / "target" / "release" / ("nim-gateway.exe" if os.name == "nt" else "nim-gateway")
        binary = os.environ.get("NGW_GW_EXE", str(default))
        proc = subprocess.Popen([binary, "--port", str(port)], cwd=ROOT, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            base = f"http://127.0.0.1:{port}"
            with httpx.Client(base_url=base, trust_env=False, timeout=20) as c:
                for _ in range(100):
                    try:
                        if c.get("/").status_code == 200:
                            break
                    except httpx.ConnectError:
                        pass
                    time.sleep(.1)
                login = c.post("/api/login", json={"username": "admin", "password": "routing-admin-pass"})
                check(login.status_code == 200, "管理员登录")
                c.headers["X-CSRF"] = login.json()["csrf"]
                graph = c.get("/api/routing/graph")
                check(graph.status_code == 200 and isinstance(graph.json().get("nodes"), list), "获取路由导图")
                payload = graph.json()
                for i, node in enumerate(payload.get("nodes", [])):
                    node["x"] = 40 + (i % 5) * 180
                    node["y"] = 30 + (i // 5) * 65
                saved = c.post("/api/routing/graph", json={"graph": payload})
                check(saved.status_code == 200 and saved.json().get("ok") is True, "保存导图布局")
                weights = c.post("/api/routing/weights", json={"cost": .5, "speed": .2, "availability": .2, "priority": .1})
                check(weights.status_code == 200, "保存模型选择权重")
                bad = c.post("/api/routing/weights", json={"cost": 2, "speed": .2, "availability": .2, "priority": .1})
                check(bad.status_code == 400, "拒绝越界评分权重")
                reset = c.post("/api/user/forgot", json={"email": "not-an-email"})
                check(reset.status_code == 400, "拒绝非法密码重置邮箱")
        finally:
            proc.terminate()
            proc.wait(timeout=10)

if __name__ == "__main__":
    main()
