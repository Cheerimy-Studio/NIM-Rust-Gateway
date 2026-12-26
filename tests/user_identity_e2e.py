# -*- coding: utf-8 -*-
"""用户身份、邮箱登录与验证码改密回归。"""
import os
import re
import socket
import socketserver
import subprocess
import tempfile
import threading
import time
from contextlib import contextmanager
from email import policy
from email.parser import BytesParser
from pathlib import Path
from queue import Queue

import httpx

ROOT = Path(__file__).resolve().parents[1]


def check(v, msg):
    assert v, msg
    print("PASS", msg, flush=True)


class _SmtpSink(socketserver.StreamRequestHandler):
    def handle(self):
        self.wfile.write(b"220 test-sink ESMTP ready\r\n")
        message = None
        for line in self.rfile:
            command = line.strip().upper()
            if message is not None:
                if line == b".\r\n":
                    self.server.messages.put(b"".join(message))
                    self.wfile.write(b"250 accepted\r\n")
                    message = None
                else:
                    message.append(line[1:] if line.startswith(b"..") else line)
            elif command.startswith((b"EHLO ", b"HELO ")):
                self.wfile.write(b"250-test-sink\r\n250 AUTH PLAIN\r\n")
            elif command == b"AUTH PLAIN":
                self.wfile.write(b"334 \r\n")
                if not self.rfile.readline():
                    return
                self.wfile.write(b"235 authenticated\r\n")
            elif command.startswith(b"AUTH PLAIN "):
                self.wfile.write(b"235 authenticated\r\n")
            elif command.startswith((b"MAIL FROM:", b"RCPT TO:")):
                self.wfile.write(b"250 ok\r\n")
            elif command == b"DATA":
                self.wfile.write(b"354 send message\r\n")
                message = []
            elif command == b"QUIT":
                self.wfile.write(b"221 bye\r\n")
                return
            else:
                self.wfile.write(b"502 unsupported command\r\n")


class _SmtpServer(socketserver.ThreadingTCPServer):
    daemon_threads = True


@contextmanager
def smtp_sink():
    # No external mail or shared capture files; use a fresh loopback port per run.
    with _SmtpServer(("127.0.0.1", 0), _SmtpSink) as server:
        server.messages = Queue()
        worker = threading.Thread(target=server.serve_forever, daemon=True)
        worker.start()
        try:
            yield server
        finally:
            server.shutdown()
            worker.join()


def main():
    work = ROOT / "target" / "e2e-tmp"
    work.mkdir(parents=True, exist_ok=True)
    executable = "nim-gateway.exe" if os.name == "nt" else "nim-gateway"
    binary = os.environ.get("NGW_GW_EXE", str(ROOT / "target" / "release" / executable))
    with tempfile.TemporaryDirectory(prefix="ngw-user-id-", dir=work) as tmp, smtp_sink() as smtp:
        with socket.socket() as s:
            s.bind(("127.0.0.1", 0))
            port = s.getsockname()[1]
        env = {**os.environ, "NGW_DATA_DIR": tmp, "NGW_ADMIN_PASSWORD": "identity-admin-pass"}
        proc = subprocess.Popen(
            [binary, "--port", str(port)],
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
                check(admin.post("/api/settings", json={"config": {
                    "smtp_host": "127.0.0.1", "smtp_port": smtp.server_address[1],
                    "smtp_tls": False, "smtp_from": "noreply@example.test",
                    "smtp_user": "test-sender", "smtp_pass": "test-smtp-password",
                }}).status_code == 200, "配置本地测试 SMTP")
                payload = {"username": "named01", "email": "named@example.test", "password": "user-pass-123", "balance": 0}
                check(admin.post("/api/users", json=payload).status_code == 200, "创建带用户名和邮箱的用户")
                check(admin.post("/api/users", json={**payload, "email": "other@example.test"}).status_code == 400, "重复用户名被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "other01"}).status_code == 400, "重复邮箱被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "short"}).status_code == 400, "少于 6 位用户名被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "bad.name"}).status_code == 400, "非法字符用户名被拒绝")
                check(admin.post("/api/users", json={**payload, "username": "noemail01", "email": ""}).status_code == 400,
                      "创建用户必须填写邮箱")
                login = "/api/user/login"
                send_code = "/api/user/password/send-code"
                change_password = "/api/user/password"
                email, old_password = payload["email"], payload["password"]
                new_password = "user-pass-456"

                check(user.post(send_code).status_code == 401, "未登录不能发送改密验证码")
                for identity, label in (
                    ({"username": payload["username"]}, "拒绝用户名登录"),
                    ({"username": email}, "拒绝通过旧 username 字段提交邮箱"),
                    ({"email": payload["username"]}, "邮箱字段不回退到用户名"),
                ):
                    r = user.post(login, json={**identity, "password": old_password})
                    check(r.status_code in (400, 401), label)
                r = user.post(login, json={"email": email.upper(), "password": old_password})
                check(r.status_code == 200 and r.json().get("username") == payload["username"]
                      and r.json().get("email") == email, "邮箱登录不区分大小写并返回用户名和邮箱")
                check(user.post(send_code).status_code in (401, 403), "已登录但缺少 CSRF 时不能发送改密验证码")
                user.headers["X-CSRF"] = r.json()["csrf"]
                changed = user.post("/api/user/username", json={"username": "renamed01", "current_password": old_password})
                check(changed.status_code == 200 and changed.json().get("username") == "renamed01", "用户中心修改用户名")
                bad = user.post("/api/user/username", json={"username": "bad.name", "current_password": old_password})
                check(bad.status_code == 400, "用户名修改拒绝非法字符")
                r = user.post(login, json={"email": email, "password": old_password})
                check(r.status_code == 200 and r.json().get("username") == "renamed01", "修改用户名后仍用原邮箱登录")
                user.headers["X-CSRF"] = r.json()["csrf"]
                old_user_cookie = user.cookies["ngw_user"]
                check(user.get("/api/user/me").status_code == 200, "改密前用户会话有效")

                legacy_payload = {"current_password": old_password, "new_password": new_password}
                check(user.post(change_password, json=legacy_payload).status_code == 400, "旧的当前密码改密请求被拒绝")
                r = user.post(send_code)
                check(r.status_code == 200, f"发送改密验证码无需请求体: HTTP {r.status_code} {r.text}")
                sent = r.json()
                check(sent.get("ok") is True and sent.get("retry_after") == 60, "发送成功并返回 60 秒重试时间")
                mail = BytesParser(policy=policy.default).parsebytes(smtp.messages.get(timeout=5))
                check(mail["To"].addresses[0].addr_spec == email, "验证码发往绑定邮箱")
                code_match = re.search(r"邮箱验证码[：:]\s*([0-9]{6})\b", mail.get_content())
                check(code_match is not None, "SMTP 收到改密验证码")
                check(user.post(change_password, json={**legacy_payload, "confirm_password": new_password}).status_code == 400,
                      "当前密码和新密码确认不能替代邮箱验证码")
                password_payload = {"code": code_match.group(1), "new_password": new_password}
                check(user.post(change_password, json=password_payload).status_code == 400, "改密必须确认新密码")
                pw = user.post(change_password, json={**password_payload, "confirm_password": new_password})
                check(pw.status_code == 200 and pw.json().get("ok") is True, "验证码改密成功")
                with httpx.Client(base_url=base, trust_env=False, timeout=20, cookies={"ngw_user": old_user_cookie}) as replay:
                    check(replay.get("/api/user/me").status_code == 401, "改密后重放旧会话被拒绝")
                    check(replay.post(login, json={"email": email, "password": old_password}).status_code == 401, "旧密码登录失败")
                    check(replay.post(login, json={"email": email, "password": new_password}).status_code == 200, "新密码登录成功")
        finally:
            proc.terminate()
            proc.wait(timeout=10)


if __name__ == "__main__":
    main()
