//! 用户端 API（/api/user/*）：登录、概览、Key 管理、调用日志、模型广场。
//!
//! 会话：ngw_user cookie（HMAC 签名，含用户 id）；POST 双提交校验 ngw_ucsrfs cookie。

use crate::store::store;
use crate::users;
use crate::util;
use crate::webhttp::*;
use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};

pub fn cookie_get(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut out = None;
    if let Some(cookie) = headers.get("cookie").and_then(|c| c.to_str().ok()) {
        for part in cookie.split(';') {
            let part = part.trim();
            if let Some(eq) = part.find('=') {
                if &part[..eq] == name {
                    out = Some(part[eq + 1..].to_string());
                }
            }
        }
    }
    out
}

fn set_cookie_header(
    name: &str,
    value: &str,
    http_only: bool,
    delete: bool,
    secure: bool,
) -> String {
    let mut s = format!("{}={}; Path=/; SameSite=Lax", name, value);
    if http_only {
        s.push_str("; HttpOnly");
    }
    if secure {
        s.push_str("; Secure");
    }
    if delete {
        s.push_str("; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
    }
    s
}

fn user_require_err() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        axum::Json(json!({"error": {"message": "未登录或会话已过期", "type": "auth"}})),
    )
        .into_response()
}

/// 用户会话校验：返回 user_id。POST 额外校验独立的 X-CSRF 请求头。
pub fn user_require(headers: &HeaderMap, is_post: bool) -> Result<String, Response> {
    let cfg = store().load();
    let secret = util::str_or(cfg.get("config").and_then(|c| c.get("session_secret")), "");
    let got = cookie_get(headers, "ngw_user").unwrap_or_default();
    let Some(uid) = users::user_session_id(&secret, &got) else {
        return Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": "未登录或会话已过期", "type": "auth"}})),
        )
            .into_response());
    };
    if !users::auth_user(&uid).is_some() {
        return Err((
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": "用户已被停用", "type": "auth"}})),
        )
            .into_response());
    }
    if is_post {
        let expect = users::user_csrf_token(&secret, &uid);
        if !csrf_header_matches(headers, &expect) {
            return Err((
                StatusCode::FORBIDDEN,
                axum::Json(
                    json!({"error": {"message": "CSRF 校验失败，请刷新页面", "type": "auth"}}),
                ),
            )
                .into_response());
        }
    }
    Ok(uid)
}

pub async fn login(headers: &HeaderMap, ip: String, body: Bytes) -> Response {
    if !login_content_type_ok(headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            axum::Json(
                json!({"error": {"message": "登录请求必须使用 application/json", "type": "auth"}}),
            ),
        )
            .into_response();
    }
    if !login_origin_ok(headers) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({"error": {"message": "跨站登录被拒绝", "type": "auth"}})),
        )
            .into_response();
    }
    let secure = headers
        .get("x-forwarded-proto")
        .and_then(|x| x.to_str().ok())
        .map(|p| {
            p.split(',')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("https")
        })
        .unwrap_or(false);
    let body_v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let cfg = store().load();
    let cfg = cfg.get("config").cloned().unwrap_or(json!({}));
    let raw_email = util::str_or(body_v.get("email"), "");
    let email = match users::normalize_email(&raw_email) {
        Ok(email) => email,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error":{"message":"请输入正确的注册邮箱","type":"auth"}})),
            )
                .into_response();
        }
    };
    let password = util::str_or(body_v.get("password"), "");
    let found = users::user_by_email(&email)
        .filter(|u| u.get("enabled").map(util::truthy).unwrap_or(false));
    let rate_key = format!("user:{ip}:{}", util::char_prefix(&email, 320));
    if !crate::admin::login_rate_ok(&rate_key) {
        return login_throttled();
    }
    let stored = found
        .as_ref()
        .map(|u| util::str_or(u.get("password_hash"), ""));
    let ok_pass = match verify_login_password(password, stored).await {
        Ok(ok) => ok,
        Err(response) => return response,
    };
    if !ok_pass {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error":{"message":"账号或密码错误","type":"auth"}})),
        )
            .into_response();
    }
    let u = found.unwrap();
    crate::admin::login_rate_clear(&rate_key);
    let uid = util::str_or(u.get("id"), "");
    let secret = util::str_or(cfg.get("session_secret"), "");
    let session = users::user_session_from_row(&secret, &u);
    let csrf = users::user_csrf_token(&secret, &uid);
    let mut resp = axum::Json(json!({"ok": true, "csrf": csrf, "username": util::str_or(u.get("username"), ""), "email": users::email_of(&u)}))
        .into_response();
    resp.headers_mut().append(
        axum::http::header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&set_cookie_header(
            "ngw_user", &session, true, false, secure,
        ))
        .unwrap(),
    );
    resp.headers_mut().append(
        axum::http::header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&set_cookie_header(
            "ngw_ucsrfs",
            &csrf,
            true,
            false,
            secure,
        ))
        .unwrap(),
    );
    resp
}

pub async fn logout(headers: &HeaderMap) -> Response {
    let uid = match user_require(headers, true) {
        Ok(uid) => uid,
        Err(response) => return response,
    };
    // 无状态 Cookie 只清浏览器端等于没退：把当前 sid 写进吊销表，旧 Cookie 立即失效
    let cookie = cookie_get(headers, "ngw_user").unwrap_or_default();
    if !cookie.is_empty() {
        let cfg = store().load();
        let secret = util::str_or(cfg.get("config").and_then(|c| c.get("session_secret")), "");
        if let Some(sid) = users::user_session_sid(&secret, &cookie) {
            users::revoke_user_session(&uid, &sid);
        }
    }
    // 删除 Cookie 与种入 Cookie 的 Secure 标记保持一致（https 部署下删除也应带 Secure）
    let secure = headers
        .get("x-forwarded-proto")
        .and_then(|x| x.to_str().ok())
        .map(|p| {
            p.split(',')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("https")
        })
        .unwrap_or(false);
    let mut resp = axum::Json(json!({"ok": true})).into_response();
    resp.headers_mut().append(
        axum::http::header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&set_cookie_header("ngw_user", "", true, true, secure))
            .unwrap(),
    );
    resp.headers_mut().append(
        axum::http::header::SET_COOKIE,
        axum::http::HeaderValue::from_str(&set_cookie_header("ngw_ucsrfs", "", true, true, secure))
            .unwrap(),
    );
    resp
}

fn me_row(u: &Value) -> Value {
    json!({
        "id": util::str_or(u.get("id"), ""),
        "username": util::str_or(u.get("username"), ""),
        "email": users::email_of(u),
        "balance": users::balance_of(u),
        "grant": util::round6(users::grant_of(u)),
        "grant_total": util::round6(util::f64_or(u.get("grant_total"), 0.0)),
        "recharge": util::round6(users::recharge_of(u)),
        "recharge_total": util::round6(util::f64_or(u.get("recharge_total"), 0.0)),
        "free_rpm": util::int_or(u.get("free_rpm"), 0),
        "paid_rpm": util::int_or(u.get("paid_rpm"), 0),
        "created_at": util::int_or(u.get("created_at"), 0),
    })
}

/// 签到状态：今日是否已签 + 当前设置（开关与金额区间，供前端渲染）。
pub async fn sign_status(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, false) else {
        return user_require_err();
    };
    let cfg_v = crate::store::store().load();
    let cfg = cfg_v.get("config").cloned().unwrap_or(json!({}));
    let (enabled, min, max) = users::sign_config(&cfg);
    let day = util::local_day(util::now_i());
    let record = match users::sign_record(&cfg_v, &uid, &day) {
        Ok(record) => record,
        Err(message) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({"error":{"message":message}})),
            )
                .into_response()
        }
    };
    let signed_today = record.is_some();
    let today_amount = record.unwrap_or(0.0);
    json_resp(json!({
        "enabled": enabled,
        "min": min,
        "max": max,
        "signed_today": signed_today,
        "today_amount": util::round6(today_amount),
        "day":day,
        "reset_in":util::tomorrow_midnight(util::now_i()).saturating_sub(util::now_i()).max(1),
    }))
}

/// 用户签到（POST）：一天一次，金额随机入赠金。
pub async fn sign(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    let (ok, msg, amount) = users::sign_today(&uid);
    if !ok {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": msg}})),
        )
            .into_response();
    }
    // 返回最新钱包
    let Some(u) = users::auth_user(&uid) else {
        return user_require_err();
    };
    json_resp(
        json!({"ok": true, "message": msg, "amount": util::round6(amount), "wallet": users::wallet_row(&u)}),
    )
}

/// 赠金/充值账本：当前与累计。
///
/// 邮箱注册 / 找回密码（公开）

/// 发送邮箱注册验证码。body: {email}
pub async fn register_send_code(ip: String, _headers: &HeaderMap, body: Bytes) -> Response {
    // 每 IP 每分钟最多 1 次验证码（防短信/邮件轰炸）
    if !crate::admin::code_rate_ok(&ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(json!({"error": {"message": "发送过于频繁，每分钟仅可发送一次"}})),
        )
            .into_response();
    }
    let body_v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let email = match users::normalize_email(&util::str_or(body_v.get("email"), "")) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error":{"message":e}})),
            )
                .into_response()
        }
    };
    let username = match users::validate_username(&util::str_or(body_v.get("username"), "")) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error":{"message":e}})),
            )
                .into_response()
        }
    };
    // 邮箱正则限制（后台配置）
    let cfg = store().load();
    let cfgc = cfg.get("config").cloned().unwrap_or(json!({}));
    let re_pat = util::str_or(cfgc.get("reg_email_regex"), "");
    if !re_pat.is_empty() {
        if let Ok(re) = regex::Regex::new(&re_pat) {
            if !re.is_match(&email) {
                let msg = util::str_or(cfgc.get("reg_email_error_msg"), "")
                    .trim()
                    .to_string();
                let msg = if msg.is_empty() {
                    "该邮箱不在允许注册的范围内".to_string()
                } else {
                    msg
                };
                return (
                    StatusCode::BAD_REQUEST,
                    axum::Json(json!({"error": {"message": msg}})),
                )
                    .into_response();
            }
        }
    }
    // 用户名与邮箱必须同时唯一；先阻止占用，再发送验证码。
    if let Some(arr) = store().load().get("users").and_then(|u| u.as_array()) {
        if let Some(message) = users::identity_conflict(arr, &username, &email) {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error":{"message":message}})),
            )
                .into_response();
        }
    }
    let code = match crate::users::email_code_create_with_username(&email, &username) {
        Ok(c) => c,
        Err(e) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({"error": {"message": e}})),
            )
                .into_response()
        }
    };
    let body_mail = format!(
        "欢迎注册言灵中转！

用户名：{}
邮箱验证码：{}（10 分钟内有效）

若非本人操作请忽略本邮件。",
        username, code
    );
    if let Err(e) = crate::mailer::send_mail(&email, "言灵中转 · 注册验证码", &body_mail).await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": {"message": e}})),
        )
            .into_response();
    }
    json_resp(json!({"ok": true, "message": "验证码已发送，请在 10 分钟内完成注册"}))
}

/// 邮箱注册。body: {email, password, code}
pub async fn register(ip: String, headers: &HeaderMap, body: Bytes) -> Response {
    if !login_content_type_ok(headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            axum::Json(json!({"error": {"message": "注册请求必须使用 application/json"}})),
        )
            .into_response();
    }
    if !login_origin_ok(headers) {
        return (
            StatusCode::FORBIDDEN,
            axum::Json(json!({"error": {"message": "跨站注册被拒绝"}})),
        )
            .into_response();
    }
    // 简单速率限制：复用登录失败限流（同一 IP）
    if !crate::admin::login_rate_ok(&format!("register:{ip}")) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(json!({"error": {"message": "尝试过于频繁，请 5 分钟后重试"}})),
        )
            .into_response();
    }
    let body_v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let email = util::str_or(body_v.get("email"), "");
    let username = util::str_or(body_v.get("username"), "");
    let password = util::str_or(body_v.get("password"), "");
    let code = util::str_or(body_v.get("code"), "");
    let (row, err) = match password_work(move || {
        users::email_register_with_username(&username, &email, &password, &code)
    })
    .await
    {
        Ok(result) => result,
        Err(response) => return response,
    };
    if let Some(u) = row {
        // 注册即登录：种会话
        let cfg = store().load();
        let cfgc = cfg.get("config").cloned().unwrap_or(json!({}));
        let secret = util::str_or(cfgc.get("session_secret"), "");
        let uid = util::str_or(u.get("id"), "");
        let session = users::user_session_from_row(&secret, &u);
        let csrf = users::user_csrf_token(&secret, &uid);
        let secure = headers
            .get("x-forwarded-proto")
            .and_then(|x| x.to_str().ok())
            .map(|p| {
                p.split(',')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("https")
            })
            .unwrap_or(false);
        let mut resp = axum::Json(json!({"ok": true, "csrf": csrf, "username": util::str_or(u.get("username"), ""), "email": users::email_of(&u)}))
            .into_response();
        resp.headers_mut().append(
            axum::http::header::SET_COOKIE,
            axum::http::HeaderValue::from_str(&set_cookie_header(
                "ngw_user", &session, true, false, secure,
            ))
            .unwrap(),
        );
        resp.headers_mut().append(
            axum::http::header::SET_COOKIE,
            axum::http::HeaderValue::from_str(&set_cookie_header(
                "ngw_ucsrfs",
                &csrf,
                true,
                false,
                secure,
            ))
            .unwrap(),
        );
        return resp;
    }
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({"error": {"message": err}})),
    )
        .into_response()
}

/// 忘记密码：发重置邮件。body: {email}
pub async fn forgot(ip: String, _headers: &HeaderMap, body: Bytes) -> Response {
    // 与注册验证码共用每 IP 每分钟 1 次的发信配额：这条路径以前没有任何限流，
    // 可以无限触发外发邮件，把 SMTP 配额打爆
    if !crate::admin::code_rate_ok(&ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(json!({"error": {"message": "发送过于频繁，每分钟仅可发送一次"}})),
        )
            .into_response();
    }
    let body_v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let raw_email = util::str_or(body_v.get("email"), "");
    let email = match users::normalize_email(&raw_email) {
        Ok(email) => email,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(json!({"error": {"message": e}})),
            )
                .into_response();
        }
    };
    // 重置链接必须使用管理员配置的公开入口。绝不能从 Host / X-Forwarded-* 拼：
    // 攻击者可以用伪造 Host 触发「给受害者发一封指向自己域名的重置邮件」，拿到 token。
    let Some(origin) = crate::webhttp::public_origin() else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(json!({"error": {"message": "管理员尚未配置公开访问地址（public_origin），无法生成重置链接"}})),
        )
            .into_response();
    };
    // 先核验邮箱是否已注册：未注册直接明确报错（本产品为内部网关，不做防枚举）
    let registered = store()
        .load()
        .get("users")
        .and_then(|u| u.as_array())
        .map(|a| a.iter().any(|u| users::email_of(u) == email.to_lowercase()))
        .unwrap_or(false);
    if !registered {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": "该邮箱未注册"}})),
        )
            .into_response();
    }
    match users::reset_token_create(&email) {
        Some((token, _uid)) => {
            let link = format!("{}/user?reset={}", origin, token);
            let body_mail = format!(
                "您（或他人）请求重置言灵中转的登录密码。

点击链接设置新密码（15 分钟内有效）：
{}

若非本人操作请忽略本邮件。",
                link
            );
            if let Err(e) =
                crate::mailer::send_mail(&email, "言灵中转 · 密码重置", &body_mail).await
            {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    axum::Json(json!({"error": {"message": e}})),
                )
                    .into_response();
            }
            json_resp(json!({"ok": true, "message": "重置邮件已发送，请在 15 分钟内完成操作"}))
        }
        None => json_resp(json!({"ok": true, "message": "若该邮箱已注册，重置邮件已发送"})),
    }
}

/// 重置密码。body: {token, password}
pub async fn reset_pw(body: Bytes) -> Response {
    let body_v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let token = util::str_or(body_v.get("token"), "");
    let password = util::str_or(body_v.get("password"), "");
    let result = match password_work(move || users::reset_with_token(&token, &password)).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    match result {
        Ok(()) => json_resp(json!({"ok": true, "message": "密码已重置，请使用新密码登录"})),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": e}})),
        )
            .into_response(),
    }
}

pub async fn password_send_code(ip: String, headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    if !crate::admin::code_rate_ok(&ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            axum::Json(json!({"error":{"message":"发送过于频繁，每分钟仅可发送一次"}})),
        )
            .into_response();
    }
    let Some(user) = users::auth_user(&uid) else {
        return user_require_err();
    };
    let email = users::email_of(&user);
    if email.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":"该账户未绑定邮箱，无法通过验证码修改密码"}})),
        )
            .into_response();
    }
    let code = match users::password_code_create(&email) {
        Ok(code) => code,
        Err(e) => {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                axum::Json(json!({"error":{"message":e},"retry_after":60})),
            )
                .into_response()
        }
    };
    let body = format!("您正在修改言灵中转账户密码。\n\n邮箱验证码：{}（10 分钟内有效）\n\n若非本人操作请忽略本邮件。", code);
    if let Err(e) = crate::mailer::send_mail(&email, "言灵中转 · 修改密码验证码", &body).await
    {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error":{"message":e}})),
        )
            .into_response();
    }
    json_resp(json!({"ok":true,"message":"验证码已发送到绑定邮箱","retry_after":60}))
}

pub async fn password_change(headers: &HeaderMap, body: Bytes) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":"请求体格式错误"}})),
        )
            .into_response();
    };
    let code = util::str_or(body.get("code"), "");
    let next = util::str_or(body.get("new_password"), "");
    let confirm = util::str_or(body.get("confirm_password"), "");
    if next.chars().count() < 6 {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":"新密码至少 6 位"}})),
        )
            .into_response();
    }
    if next != confirm {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":"两次输入的新密码不一致"}})),
        )
            .into_response();
    }
    let Some(user) = users::auth_user(&uid) else {
        return user_require_err();
    };
    let email = users::email_of(&user);
    if email.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":"该账户未绑定邮箱，无法通过验证码修改密码"}})),
        )
            .into_response();
    }
    let result = match password_work(move || users::reset_with_code(&email, &code, &next)).await {
        Ok(result) => result,
        Err(response) => return response,
    };
    match result {
        Ok(()) => {
            let mut resp = json_resp(json!({"ok": true, "message": "密码已更新，请重新登录"}));
            let secure = headers
                .get("x-forwarded-proto")
                .and_then(|x| x.to_str().ok())
                .map(|p| {
                    p.split(',')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .eq_ignore_ascii_case("https")
                })
                .unwrap_or(false);
            resp.headers_mut().append(
                axum::http::header::SET_COOKIE,
                axum::http::HeaderValue::from_str(&set_cookie_header(
                    "ngw_user", "", true, true, secure,
                ))
                .unwrap(),
            );
            resp.headers_mut().append(
                axum::http::header::SET_COOKIE,
                axum::http::HeaderValue::from_str(&set_cookie_header(
                    "ngw_ucsrfs",
                    "",
                    true,
                    true,
                    secure,
                ))
                .unwrap(),
            );
            resp
        }
        Err(message) => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":message}})),
        )
            .into_response(),
    }
}

pub async fn username_change(headers: &HeaderMap, body: Bytes) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":"请求体格式错误"}})),
        )
            .into_response();
    };
    let username = util::str_or(body.get("username"), "").trim().to_string();
    let current_password = util::str_or(body.get("current_password"), "");
    let result =
        match password_work(move || users::change_username(&uid, &username, &current_password))
            .await
        {
            Ok(result) => result,
            Err(response) => return response,
        };
    match result {
        Ok(username) => {
            json_resp(json!({"ok": true, "username": username, "message": "用户名已更新"}))
        }
        Err(message) => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error":{"message":message}})),
        )
            .into_response(),
    }
}

pub async fn wallet(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, false) else {
        return user_require_err();
    };
    let Some(u) = users::auth_user(&uid) else {
        return user_require_err();
    };
    json_resp(json!({"wallet": users::wallet_row(&u)}))
}

pub async fn me(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, false) else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": "未登录或会话已过期", "type": "auth"}})),
        )
            .into_response();
    };
    let Some(u) = users::auth_user(&uid) else {
        return (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": "用户已被停用", "type": "auth"}})),
        )
            .into_response();
    };
    json_resp(me_row(&u))
}

pub async fn keys(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, false) else {
        return user_require_err();
    };
    json_resp(json!({"rows": users::list_keys(&uid)}))
}

pub async fn keys_add(headers: &HeaderMap, body: Bytes) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": "请求体格式错误"}})),
        )
            .into_response();
    };
    let name = util::str_or(body.get("name"), "");
    let kind = util::str_or(body.get("kind"), "all");
    let row = users::add_key_kind(&uid, &name, &kind);
    if row.get("error").is_some() {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": util::str_or(row.get("error"), "创建失败")}})),
        )
            .into_response();
    }
    json_resp(json!({"ok": true, "key": row}))
}

pub async fn keys_op(headers: &HeaderMap, body: Bytes) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    let Ok(body) = serde_json::from_slice::<Value>(&body) else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": "请求体格式错误"}})),
        )
            .into_response();
    };
    let op = util::str_or(body.get("op"), "");
    let key_id = util::str_or(body.get("id"), "");
    if !["enable", "disable", "delete"].contains(&op.as_str()) {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": "未知操作"}})),
        )
            .into_response();
    }
    let ok = users::key_op(&uid, &key_id, &op);
    json_resp(json!({"ok": ok}))
}

pub async fn logs(headers: &HeaderMap, raw_query: Option<String>) -> Response {
    let Ok(uid) = user_require(headers, false) else {
        return user_require_err();
    };
    let mut kind = String::from("all");
    let mut page: i64 = 1;
    let mut per: usize = 50;
    if let Some(q) = raw_query {
        for kv in q.split('&') {
            if let Some((k, v)) = kv.split_once('=') {
                match k {
                    "kind" => kind = v.to_string(),
                    "page" => page = v.parse::<i64>().unwrap_or(1),
                    "per" => per = v.parse::<usize>().unwrap_or(50),
                    _ => {}
                }
            }
        }
    }
    let kind = match kind.as_str() {
        "paid" | "free" => kind,
        _ => "all".to_string(),
    };
    let (rows, total) = users::user_logs_page(&uid, &kind, page, per.clamp(1, 300));
    json_resp(json!({"rows": rows, "total": total, "kind": kind, "per": per.clamp(1, 300)}))
}

/// 模型广场：对外可用模型 + 免费/价格。
pub async fn models(headers: &HeaderMap) -> Response {
    if let Err(e) = user_require(headers, false) {
        return e;
    }
    json_resp(json!({"rows": users::model_square()}))
}

/// 用户面板对话测试：签发/复用本人 Key，前端持 Key 直连 /v1，
/// 计费、限速、调用日志与真实调用完全一致。
pub async fn test_key(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, true) else {
        return user_require_err();
    };
    match users::ensure_test_key(&uid) {
        Some(k) => json_resp(json!({"key": k})),
        None => (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(json!({"error": {"message": "无法取得测试 Key"}})),
        )
            .into_response(),
    }
}

/// 用户面板与脚本（登录页由 /user 按会话状态切换）。
pub async fn refresh_login(headers: &HeaderMap) -> Response {
    let cfg = store().load();
    let secret = util::str_or(cfg.get("config").and_then(|c| c.get("session_secret")), "");
    let session = cookie_get(headers, "ngw_user").unwrap_or_default();
    match users::user_session_id(&secret, &session) {
        Some(uid) => {
            if users::auth_user(&uid).is_some() {
                let csrf = users::user_csrf_token(&secret, &uid);
                json_resp(json!({"ok": true, "csrf": csrf,
                    "username": users::get_user_by_id(&uid).map(|u| util::str_or(u.get("username"), "")).unwrap_or_default(),
                    "email": users::get_user_by_id(&uid).map(|u| users::email_of(&u)).unwrap_or_default()}))
            } else {
                (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(json!({"error": {"message": "用户已被停用", "type": "auth"}})),
                )
                    .into_response()
            }
        }
        None => (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": "未登录", "type": "auth"}})),
        )
            .into_response(),
    }
}

/// 用户面板概览统计：总调用次数、总消费、Key 数、最近 5 条日志。
pub async fn stats(headers: &HeaderMap) -> Response {
    let Ok(uid) = user_require(headers, false) else {
        return user_require_err();
    };
    let db = store().load();
    // 累计口径读用户行上的持久计数器（bill 时累加）：日志有保留上限会被裁剪，
    // 对日志求和只会越用越少，不是真累计
    let Some(u) = db
        .get("users")
        .and_then(|a| a.as_array())
        .and_then(|a| a.iter().find(|u| util::str_or(u.get("id"), "") == uid))
    else {
        return user_require_err();
    };
    let total_calls = util::int_or(u.get("paid_calls"), 0) + util::int_or(u.get("free_calls"), 0);
    let total_cost = util::f64_or(u.get("total_cost"), 0.0);
    let key_count = db
        .get("user_tokens")
        .and_then(|t| t.as_array())
        .map(|a| {
            a.iter()
                .filter(|t| {
                    util::str_or(t.get("user_id"), "") == uid
                        && t.get("enabled").map(util::truthy).unwrap_or(false)
                })
                .count()
        })
        .unwrap_or(0);
    // 最近调用仍来自日志（只展示，不承担累计口径）
    let mut my_logs: Vec<Value> = Vec::new();
    for key in ["user_logs_paid", "user_logs_free"] {
        if let Some(a) = db.get(key).and_then(|l| l.as_array()) {
            my_logs.extend(
                a.iter()
                    .filter(|r| util::str_or(r.get("user_id"), "") == uid)
                    .cloned(),
            );
        }
    }
    my_logs.sort_by_key(|r| std::cmp::Reverse(util::int_or(r.get("t"), 0)));
    let recent: Vec<Value> = my_logs
        .iter()
        .take(5)
        .map(|r| {
            json!({
                "t": util::int_or(r.get("t"), 0),
                "model": util::str_or(r.get("model"), ""),
                "st": util::int_or(r.get("st"), 0),
                "cost": util::f64_or(r.get("cost"), 0.0),
            })
        })
        .collect();
    json_resp(json!({
        "total_calls": total_calls,
        "free_calls": util::int_or(u.get("free_calls"), 0),
        "paid_calls": util::int_or(u.get("paid_calls"), 0),
        "total_cost": util::round6(total_cost),
        "key_count": key_count,
        "recent": recent,
    }))
}
