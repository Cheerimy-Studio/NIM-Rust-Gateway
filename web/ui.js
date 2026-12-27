(() => {
'use strict';
let dialogCount = 0;
window.NGW_UI = {
  async copyText(text) {
    if (!text) return false;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch { /* 在未授权或非安全上下文中尝试浏览器兼容方式。 */ }
    const previous = document.activeElement;
    const field = document.createElement('textarea');
    field.readOnly = true;
    field.value = text;
    field.style.cssText = 'position:fixed;opacity:0;top:0;left:0';
    document.body.appendChild(field);
    try {
      field.select();
      return document.execCommand('copy');
    } catch {
      return false;
    } finally {
      field.value = '';
      field.remove();
      if (previous?.isConnected) previous.focus({preventScroll:true});
    }
  },
  // 两个控制台共用原生锚点。首次访问修正无效地址，后续切换保留前进、后退历史。
  consoleNav() {
    const sidebar = document.querySelector('.sidebar');
    const toggle = document.getElementById('nav-toggle');
    const links = [...sidebar.querySelectorAll('nav a[href^="#"]')];
    const search = document.getElementById('nav-search');
    const small = matchMedia('(max-width: 860px)');
    const filter = () => {
      const query = search.value.trim().toLowerCase();
      let hits = 0;
      for (const link of sidebar.querySelectorAll('nav a')) {
        link.hidden = !link.textContent.toLowerCase().includes(query);
        if (!link.hidden) hits++;
      }
      sidebar.querySelectorAll('.nav-label').forEach(el => el.hidden = !!query);
      document.getElementById('nav-empty').hidden = !!hits;
    };
    function setOpen(open) {
      sidebar.classList.toggle('expanded', open);
      toggle.setAttribute('aria-expanded', String(open));
      if (!open && search?.value) { search.value = ''; filter(); }
    }
    toggle.onclick = () => setOpen(!sidebar.classList.contains('expanded'));
    small.addEventListener('change', () => setOpen(false));
    sidebar.addEventListener('keydown', event => {
      if (event.isComposing) return;
      if (event.key === 'Escape') {
        if (search?.value) { search.value = ''; filter(); }
        else if (small.matches) { setOpen(false); toggle.focus(); }
      }
      if (event.key === 'Enter' && event.target === search) {
        sidebar.querySelector('nav a:not([hidden])')?.click();
      }
    });
    search?.addEventListener('input', filter);
    sidebar.addEventListener('click', e => {
      const a = e.target.closest('a');
      if (!a || e.ctrlKey || e.metaKey || e.shiftKey || e.altKey) return;
      setOpen(false);
      if (small.matches && a.hash) toggle.focus({preventScroll:true});
    });
    return name => {
      const hash = '#' + name;
      if (location.hash !== hash) history.replaceState(null, '', hash);
      for (const link of links) {
        const active = link.hash === hash;
        link.classList.toggle('active', active);
        if (active) link.setAttribute('aria-current', 'page');
        else link.removeAttribute('aria-current');
      }
      document.querySelectorAll('.pane').forEach(p => p.classList.toggle('active', p.id === 'pane-' + name));
      setOpen(false);
      window.scrollTo(0, 0);
    };
  },
  paid(p) {
    if (typeof p === 'number') return p > 0;
    if (!p || p.mode !== 'token') return false;
    return Number(p.input) > 0 || Number(p.output) > 0 || Number(p.cache) > 0
      || (p.tiers || []).some(t => Number(t.input) > 0 || Number(t.output) > 0 || Number(t.cache) > 0);
  },
  // 最近 10 次请求热力图：1=成功（绿），2=重试后成功（黄），0=失败（红），空=无数据。
  // 入参按新→旧传入，展示时翻转成旧→新（左旧右新）。
  heatSquares(flags, slotCount = 10) {
    const count = Math.max(1, Math.min(40, Math.trunc(Number(slotCount)) || 10));
    const vals = Array.isArray(flags) ? flags.map(Number).filter(v => v === 0 || v === 1 || v === 2).slice(0, count) : [];
    const slots = new Array(count).fill(null);
    for (let i = 0; i < vals.length; i++) slots[count - 1 - i] = vals[i];
    const cls = {1: 'ok', 2: 'warn', 0: 'bad'};
    const name = {1: '成功', 2: '重试后成功', 0: '失败'};
    return '<span class="heat" role="img" aria-label="最近 ' + count + ' 次请求，左旧右新，绿=成功，黄=重试后成功，红=失败">' +
      slots.map((v, i) => '<i class="heat-sq ' + (v === null ? 'none' : cls[v]) + '" title="第 ' +
        (i + 1) + ' 格：' + (v === null ? '暂无数据' : name[v]) + '"></i>').join('') + '</span>';
  },
  pricingText(p) {
    if (!p || typeof p === 'number') return p > 0 ? '¥' + p + ' / 次' : '免费';
    if (p.mode !== 'token') return '未配置';
    let text = '输入 ¥' + p.input + ' · 输出 ¥' + p.output + (p.cache != null ? ' · 缓存 ¥' + p.cache : '') + ' / 百万 token';
    for (const t of p.tiers || []) text += '；输入 ≥ ' + t.min_input + '：¥' + t.input + ' / ¥' + t.output + (t.cache != null ? ' / 缓存 ¥' + t.cache : '');
    return text;
  },
  dialog({title = '确认操作', body = '', input = null, fields = null, danger = false, okText = '确定', signal = null, validate = null, onSubmit = null}) {
    return new Promise(resolve => {
      const previous = document.activeElement;
      const mask = document.createElement('div'); mask.className = 'ui-mask';
      const box = document.createElement('div'); box.className = 'ui-dialog'; box.tabIndex = -1;
      box.setAttribute('role', 'dialog'); box.setAttribute('aria-modal', 'true');
      const heading = document.createElement('div'); heading.className = 'ui-title';
      heading.id = 'ui-dialog-' + (++dialogCount); heading.textContent = title;
      box.setAttribute('aria-labelledby', heading.id);
      box.append(heading);
      if (body) {
        const text = document.createElement('div'); text.className = 'ui-msg'; text.textContent = body;
        text.id = heading.id + '-body'; box.setAttribute('aria-describedby', text.id);
        box.append(text);
      }
      const multiple = Array.isArray(fields);
      const specs = multiple ? fields : (input !== null ? [input] : []);
      const controls = [];
      for (const spec of specs) {
        const wrap = document.createElement('div'); wrap.className = 'ui-field';
        const field = document.createElement('input'); field.className = 'form-control';
        field.id = heading.id + '-field-' + controls.length;
        field.type = spec.type || 'text'; field.value = spec.value ?? ''; field.placeholder = spec.placeholder || '';
        if (spec.autocomplete) field.autocomplete = spec.autocomplete;
        if (spec.inputMode) field.inputMode = spec.inputMode;
        if (spec.maxLength != null) field.maxLength = spec.maxLength;
        if (spec.label) {
          const label = document.createElement('label'); label.className = 'form-label small fw-semibold';
          label.htmlFor = field.id; label.textContent = spec.label; wrap.append(label);
        } else {
          field.setAttribute('aria-label', title);
        }
        let action = null;
        if (spec.action) {
          const row = document.createElement('div'); row.className = 'ui-field-row';
          action = document.createElement('button'); action.type = 'button';
          action.className = 'btn btn-outline-secondary'; action.textContent = spec.action.text;
          row.append(field, action); wrap.append(row);
        } else {
          wrap.append(field);
        }
        box.append(wrap);
        controls.push({spec, field, action, cooldownUntil: 0, timer: null});
      }
      const error = document.createElement('div'); error.className = 'ui-feedback ui-error'; error.setAttribute('role', 'alert');
      const status = document.createElement('div'); status.className = 'ui-feedback'; status.setAttribute('role', 'status');
      const foot = document.createElement('div'); foot.className = 'ui-foot';
      const cancel = document.createElement('button'); cancel.className = 'btn btn-outline-secondary'; cancel.textContent = '取消';
      const ok = document.createElement('button'); ok.className = 'btn ' + (danger ? 'btn-danger' : 'btn-primary'); ok.textContent = okText;
      cancel.type = ok.type = 'button'; foot.append(cancel, ok); box.append(error, status, foot); mask.append(box); document.body.append(mask);
      let closed = false;
      let busy = null;
      const cancelled = multiple || input !== null ? null : false;
      const finish = value => {
        if (closed) return;
        closed = true;
        controls.forEach(control => clearInterval(control.timer));
        mask.remove(); document.removeEventListener('keydown', onKey, true);
        if (signal) signal.removeEventListener('abort', abort);
        if (previous?.isConnected) previous.focus();
        resolve(value);
      };
      const abort = () => finish(cancelled);
      const dismiss = () => { if (!busy) abort(); };
      const updateAction = control => {
        const {action, spec} = control;
        const left = Math.max(0, Math.ceil((control.cooldownUntil - Date.now()) / 1000));
        action.disabled = !!busy || left > 0;
        action.textContent = busy === action ? '发送中…' : left ? `${left} 秒后重发` : spec.action.text;
        if (!left && control.timer !== null) {
          clearInterval(control.timer); control.timer = null;
        }
      };
      const setBusy = button => {
        busy = button;
        if (busy) box.focus();
        box.setAttribute('aria-busy', String(!!busy));
        for (const control of controls) {
          control.field.disabled = !!busy;
          if (control.action) updateAction(control);
        }
        cancel.disabled = ok.disabled = !!busy;
        ok.textContent = busy === ok ? '处理中…' : okText;
      };
      for (const control of controls) {
        const {action, field, spec} = control;
        if (!action) continue;
        action.onclick = async () => {
          if (busy || action.disabled) return;
          error.textContent = status.textContent = '';
          setBusy(action);
          let message, failure;
          try {
            message = await spec.action.run();
            if (!closed && spec.action.cooldown > 0) {
              control.cooldownUntil = Date.now() + spec.action.cooldown * 1000;
              control.timer = setInterval(() => updateAction(control), 1000);
            }
          } catch (e) {
            failure = e?.message || '操作失败，请重试';
          }
          if (closed) return;
          setBusy(null);
          if (failure) { error.textContent = failure; action.focus(); }
          else { status.textContent = message || ''; field.focus(); }
        };
      }
      const submit = async () => {
        if (busy) return;
        const value = multiple ? Object.fromEntries(controls.map(({spec, field}) =>
          [spec.name, field.type === 'password' ? field.value : field.value.trim()])) :
          (input !== null ? controls[0].field.value.trim() : true);
        error.textContent = '';
        const issue = validate?.(value);
        if (issue) {
          error.textContent = issue.message;
          (controls.find(({spec}) => spec.name === issue.field)?.field || ok).focus();
          return;
        }
        if (onSubmit) {
          const focused = document.activeElement;
          setBusy(ok);
          try {
            await onSubmit(value);
          } catch (e) {
            if (closed) return;
            setBusy(null);
            error.textContent = e?.message || '操作失败，请重试';
            (box.contains(focused) ? focused : ok).focus();
            return;
          }
        }
        finish(value);
      };
      const onKey = e => {
        if (e.key === 'Escape' && !e.isComposing) { e.preventDefault(); e.stopImmediatePropagation(); dismiss(); }
        if (e.key === 'Enter' && !e.isComposing && controls.some(x => x.field === e.target)) { e.preventDefault(); submit(); }
        if (e.key === 'Tab') {
          const focusables = [...controls.flatMap(({field, action}) => [field, action]), cancel, ok].filter(el => el && !el.disabled);
          if (!focusables.length) { e.preventDefault(); return; }
          const active = document.activeElement;
          const first = focusables[0], last = focusables[focusables.length - 1];
          if (!focusables.includes(active) || (e.shiftKey ? active === first : active === last)) {
            e.preventDefault(); (e.shiftKey ? last : first).focus();
          }
        }
      };
      cancel.onclick = dismiss; ok.onclick = submit; mask.onclick = e => { if (e.target === mask) dismiss(); };
      document.addEventListener('keydown', onKey, true);
      if (signal) { signal.addEventListener('abort', abort, {once:true}); if (signal.aborted) { abort(); return; } }
      (controls[0]?.field || (danger ? cancel : ok)).focus();
      controls[0]?.field.select();
    });
  }
};
})();
