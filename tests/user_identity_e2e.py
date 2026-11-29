# -*- coding: utf-8 -*-
"""用户用户名/邮箱唯一性与双入口登录回归。"""
import os
import socket
import subprocess
import tempfile
import time
from pathlib import Path

import httpx

ROOT = Path(__file__).resolve().parents[1]


def check(v, msg):
    assert v, msg
    print("PASS", msg, flush=True)


def main():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    work = ROOT / "target" / "e2e-tmp"
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="ngw-user-id-", dir=work) as tmp:
        env = {**os.environ, "NGW_DATA_DIR": tmp, "NGW_ADMIN_PASSWORD": "identity-admin-pass"}
        proc = subprocess.Popen(
            [str(ROOT / "target" / "release" / "nim-gateway.exe"), "--port", str(port)],
            cwd=ROOT,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            base = f"http://127.0.0.1:{port}"
            with httpx.Client(base_url=base, trust_env=False, timeout=20) as admin, httpx.Client(base_url=base, trust_env=False, timeout=20) as user:
                for _ in range(100):
                    try:
                        if admin.get("/").status_code == 200:
                            break
                    except httpx.ConnectError:
                        pass
                    time.sleep(.1)
                r = admin.post("/api/login", json={"username": "admin", "password": "identity-admin-pass"})
                check(r.status_code == 200, "管理员登录")
                admin.headers["X-CSRF"] = r.json()["csrf"]
                payload = {"username": "named01", "email": "named@example.test", "password": "user-pass-123", "balance": 0}
                check(admin.post("/api/users", json=payload).status_code == 200, "创建带用户名和邮箱的用户")
                check(admin.post("/api/users", json={**payload, "email": "other@example.test"}).status_code == 400, "重复用户名被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "other01"}).status_code == 400, "重复邮箱被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "short"}).status_code == 400, "少于 6 位用户名被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "bad.name"}).status_code == 400, "非法字符用户名被拒绝")
                r = user.post("/api/user/login", json={"username": "named01", "password": "user-pass-123"})
                check(r.status_code == 200 and r.json().get("email") == "named@example.test", "用户名登录成功并返回邮箱")
                user.post("/api/user/logout")
                r = user.post("/api/user/login", json={"username": "NAMED@EXAMPLE.TEST", "password": "user-pass-123"})
                check(r.status_code == 200 and r.json().get("username") == "named01", "邮箱登录成功并返回用户名")
                user.headers["X-CSRF"] = r.json()["csrf"]
                changed = user.post("/api/user/username", json={"username": "renamed01", "current_password": "user-pass-123"})
                check(changed.status_code == 200 and changed.json().get("username") == "renamed01", "用户中心修改用户名")
                r = user.post("/api/user/login", json={"username": "renamed01", "password": "user-pass-123"})
                check(r.status_code == 200, "修改后新用户名登录成功")
                bad = user.post("/api/user/username", json={"username": "bad.name", "current_password": "user-pass-123"})
                check(bad.status_code == 400, "用户名修改拒绝非法字符")
                r = user.post("/api/user/login", json={"username": "renamed01", "password": "user-pass-123"})
                user.headers["X-CSRF"] = r.json()["csrf"]
                pw = user.post("/api/user/password", json={"current_password": "user-pass-123", "new_password": "user-pass-456"})
                check(pw.status_code == 200, "用户中心修改密码")
                r = user.post("/api/user/login", json={"username": "renamed01", "password": "user-pass-456"})
                check(r.status_code == 200, "新密码登录成功")
        finally:
            proc.terminate()
            proc.wait(timeout=10)


if __name__ == "__main__":
    main()
