"""Private local conversation notes. Do not move sign-in data or client state."""

from __future__ import annotations

import base64
import json
import os
import re
import shutil
import tempfile
from pathlib import Path

from codex_activity import private_dir, write_private
from codex_profiles import discover_profiles
from codex_sessions import PARENT, UUID_RE, read_meta

_SYNTHETIC_RELAY_RE = re.compile(
    r"^\s*(?:продолжи|continue)\s+(?:работу\s+)?(?:сессии|сессию|session)?\s*"
    r"[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}"
    r"(?:\s*\((?:диалог|история|лог)[^)]*\))?\s*\.?\s*$",
    re.IGNORECASE,
)

_DATA_IMAGE_RE = re.compile(r"^data:image/(png|jpeg|jpg|webp);base64,(.+)$", re.IGNORECASE | re.DOTALL)
REQUEST_HEADER = "\n\n### Новая просьба пользователя\n\n"


def _extract_text_blocks(content) -> str:
    if isinstance(content, str):
        return content.strip()
    if not isinstance(content, list):
        return ""
    parts: list[str] = []
    for item in content:
        if isinstance(item, str):
            if item.strip():
                parts.append(item.strip())
        elif isinstance(item, dict):
            txt = item.get("text")
            if isinstance(txt, str) and txt.strip():
                parts.append(txt.strip())
    return "\n".join(parts).strip()


def _is_synthetic_relay_prompt(text: str) -> bool:
    s = (text or "").strip()
    if not s:
        return False
    if s.startswith("Продолжи работу сессии ") and (
        "Готовая чистая стенограмма" in s or "Встроенный read_thread" in s
    ):
        return True
    return bool(_SYNTHETIC_RELAY_RE.match(s))


def _clip_extreme(text: str, max_chars: int = 120_000) -> str:
    if len(text) <= max_chars:
        return text
    return text[:max_chars] + "\n… [обрезано из-за экстремального размера, полный текст в сыром .jsonl]"


def _save_fallback_b64_image(data_url: str, session_id: str, idx: int, folder: Path) -> str | None:
    m = _DATA_IMAGE_RE.match(data_url.strip())
    if not m or not UUID_RE.fullmatch(session_id):
        return None
    ext = m.group(1).lower()
    if ext == "jpeg":
        ext = "jpg"
    try:
        raw = base64.b64decode(m.group(2), validate=True)
        out = folder / f"image-{session_id}-{idx}.{ext}"
        with os.fdopen(os.open(out, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600), "wb") as image:
            image.write(raw)
        return str(out)
    except (ValueError, OSError):
        return None


def _parse_single_rollout_dialogue(rollout_path: Path, account_hint: str, folder: Path) -> dict:
    """
    Preserve the order of user messages, progress updates and final replies.
    """
    session_id = ""
    session_cwd = ""

    turns: list[tuple] = []
    fallback_user_turns = []
    fallback_assistant_turns = []
    legacy_user, legacy_assistant = [], []
    b64_image_pool: list[str] = []
    b64_cursor = 0
    img_counter = 0

    with rollout_path.open("r", encoding="utf-8", errors="replace") as f:
        for idx, raw_line in enumerate(f):
            raw_line = raw_line.strip()
            if not raw_line:
                continue
            try:
                obj = json.loads(raw_line)
            except (ValueError, RecursionError):
                continue

            if not isinstance(obj, dict):
                continue
            otype = obj.get("type")
            pl = obj.get("payload")
            if not isinstance(pl, dict):
                continue

            if otype == "session_meta":
                new_id = str(pl.get("session_id") or pl.get("id") or session_id)
                if not UUID_RE.fullmatch(new_id) or (session_id and session_id != new_id):
                    raise ValueError("The conversation ID changed during the read.")
                session_id = new_id
                session_cwd = str(pl.get("cwd") or session_cwd)

            elif otype == "response_item":
                if pl.get("type") == "message" and pl.get("role") == "user":
                    content = pl.get("content")
                    if isinstance(content, list):
                        for blk in content:
                            if isinstance(blk, dict) and blk.get("type") == "input_image":
                                url = blk.get("image_url")
                                if isinstance(url, str) and url.startswith("data:image/"):
                                    b64_image_pool.append(url)
                    txt = _extract_text_blocks(content)
                    if (
                        txt
                        and not txt.startswith("# AGENTS.md")
                        and not txt.startswith("<environment_context>")
                        and not txt.startswith("<permissions")
                    ):
                        fallback_user_turns.append((idx, "user", txt))
                elif pl.get("type") == "message" and pl.get("role") == "assistant":
                    text = _extract_text_blocks(pl.get("content"))
                    phase = pl.get("phase")
                    if text and phase in (None, "final", "final_answer", "commentary"):
                        fallback_assistant_turns.append(
                            (idx, "progress" if phase == "commentary" else "answer", text)
                        )

            elif otype == "event_msg" and pl.get("type") in ("user_message", "agent_message"):
                text = _extract_text_blocks(pl.get("message"))
                if text and pl["type"] == "user_message":
                    legacy_user.append((idx, "user", text))
                elif text:
                    legacy_assistant.append(
                        (idx, "progress" if pl.get("phase") == "commentary" else "answer", text)
                    )
            elif otype == "event_msg" and pl.get("type") == "item_completed":
                item = pl.get("item")
                if not isinstance(item, dict):
                    continue
                itype = item.get("type")
                if itype == "UserMessage":
                    content = item.get("content")
                    text_parts: list[str] = []
                    img_paths: list[str] = []

                    if isinstance(content, list):
                        for blk in content:
                            if isinstance(blk, str) and blk.strip():
                                text_parts.append(blk.strip())
                            elif isinstance(blk, dict):
                                btype = blk.get("type")
                                if btype == "local_image":
                                    img_counter += 1
                                    p_raw = str(blk.get("path") or "")
                                    resolved_img = p_raw
                                    if not (p_raw and Path(p_raw).is_file()):
                                        if b64_cursor < len(b64_image_pool):
                                            saved = _save_fallback_b64_image(
                                                b64_image_pool[b64_cursor],
                                                session_id or "session",
                                                img_counter,
                                                folder,
                                            )
                                            b64_cursor += 1
                                            if saved:
                                                resolved_img = saved
                                    else:
                                        if b64_cursor < len(b64_image_pool):
                                            b64_cursor += 1
                                    if resolved_img:
                                        img_paths.append(resolved_img)
                                else:
                                    t_val = blk.get("text")
                                    if isinstance(t_val, str) and t_val.strip():
                                        text_parts.append(t_val.strip())
                    elif isinstance(content, str) and content.strip():
                        text_parts.append(content.strip())

                    body = "\n".join(text_parts).strip()
                    prefix_imgs: list[str] = []
                    for k, ipath in enumerate(img_paths, 1):
                        placeholder = f"[Image #{k}]"
                        annotated = f"[Image #{k}: {ipath}]"
                        if placeholder in body:
                            body = body.replace(placeholder, annotated, 1)
                        else:
                            prefix_imgs.append(annotated)
                    if prefix_imgs:
                        body = ("\n".join(prefix_imgs) + ("\n\n" + body if body else "")).strip()

                    if body:
                        turns.append((idx, "user", body))

                elif itype == "AgentMessage":
                    txt = _extract_text_blocks(item.get("content"))
                    phase = str(item.get("phase") or "commentary")
                    if txt:
                        turns.append(
                            (idx, "answer" if phase in ("final", "final_answer") else "progress", txt)
                        )

    if not any(role == "user" for _, role, _ in turns):
        turns.extend(legacy_user or fallback_user_turns)
    if not any(role != "user" for _, role, _ in turns):
        turns.extend(legacy_assistant or fallback_assistant_turns)
    turns.sort(key=lambda t: t[0])
    if not UUID_RE.fullmatch(session_id):
        raise ValueError("Cannot identify the source conversation.")
    return {
        "id": session_id.lower(),
        "account": account_hint,
        "cwd": session_cwd,
        "path": rollout_path,
        "turns": turns,
    }


def _linked(profiles, parent, cwd):
    if not parent or not UUID_RE.fullmatch(parent):
        return None
    for name, folder, _ in profiles:
        for path in (folder / "sessions").rglob(f"rollout-*-{parent}.jsonl"):
            if path.is_symlink():
                continue
            sid, meta = read_meta(path)
            if sid == parent and meta and os.path.realpath(meta.get("cwd") or "/") == cwd:
                return name, path
    return None


def build_handoff_markdown(rollout_path, old_account, accounts_dir, expected_cwd, expected_sid=None):
    """A new private snapshot per continuation, even for two reads of one conversation."""
    folder = Path(
        tempfile.mkdtemp(prefix="conversation-", dir=private_dir(accounts_dir / ".relay-history"))
    )
    try:
        return _write_handoff(
            folder, rollout_path, old_account, accounts_dir, expected_cwd, expected_sid
        )
    except BaseException:
        # Only discard our own incomplete temporary snapshot.
        shutil.rmtree(folder, ignore_errors=True)
        raise


def _write_handoff(folder, rollout_path, old_account, accounts_dir, expected_cwd, expected_sid):
    cwd = os.path.realpath(expected_cwd)
    chain = []
    seen = set()
    profiles = discover_profiles(accounts_dir)
    pair = (old_account, Path(rollout_path))
    while pair and len(chain) < 15:
        name, path = pair
        sid, meta = read_meta(path)
        if not sid or path.is_symlink() or os.path.realpath(meta.get("cwd") or "/") != cwd:
            raise ValueError("The conversation folder changed. Reopen the conversation picker.")
        if expected_sid and not chain and sid != expected_sid:
            raise ValueError("The source conversation changed. Open the picker again.")
        if sid in seen:
            break
        seen.add(sid)
        doc = _parse_single_rollout_dialogue(path, name, folder)
        if doc["id"] != sid or os.path.realpath(doc["cwd"] or "/") != cwd:
            raise ValueError("The conversation changed during the read.")
        chain.insert(0, doc)
        first = next((body for _, role, body in doc["turns"] if role == "user"), "")
        link = PARENT.match(first)
        parent = link[1].lower() if link else str(meta.get("forked_from_id") or "").lower()
        pair = _linked(profiles, parent, cwd) if parent and parent not in seen else None
    if not chain or not any(role == "user" for doc in chain for _, role, _ in doc["turns"]):
        raise ValueError("No user conversation was saved. Cannot continue from an empty history.")
    sid = chain[-1]["id"]
    items = []
    pending = False
    headings = {"user": "### Пользователь", "progress": "#### Ход работы", "answer": "### Ответ"}
    header = [f"# История разговора {sid}", "", f"Рабочая папка — {cwd}", ""]
    for number, doc in enumerate(chain):
        header.append(f"- {doc['path']}")
        first = True
        for _, role, body in doc["turns"]:
            if role == "user":
                if first and number:
                    initial, _, extra = body.partition(REQUEST_HEADER)
                    if _is_synthetic_relay_prompt(initial):
                        body = extra.strip()
                        if not body:
                            first = False
                            continue
                first = False
                pending = True
            elif role == "answer":
                pending = False
            items.append((role, headings[role] + "\n\n" + _clip_extreme(body)))
    if pending:
        items.append(("note", "Итоговый ответ на последнюю просьбу отсутствует."))
    if sum(len(t.encode("utf-8")) for _, t in items) > 180_000:
        items = [
            (role, txt)
            for i, (role, txt) in enumerate(items)
            if role != "progress" or i >= len(items) - 3
        ]
    # Prefer recent context. Original local logs remain available if older material was elided.
    prefix = "\n".join(header) + "\n"
    elided = "Часть ранней истории доступна в исходных журналах."
    kept = []
    left = 180_000 - len(prefix.encode("utf-8")) - len(elided.encode("utf-8")) - 8
    for _, part in reversed(items):
        encoded = part.encode("utf-8")
        if len(encoded) + 2 > left:
            if left > 1024:
                kept.append("… " + encoded[-(left - 40) :].decode("utf-8", errors="ignore"))
            kept.append(elided)
            break
        kept.append(part)
        left -= len(encoded) + 2
    dest = folder / "conversation.md"
    write_private(dest, prefix + "\n\n".join(reversed(kept)) + "\n")
    return dest, {"session_id": sid, "unanswered": pending, "chain_length": len(chain)}


def build_handoff_prompt(sid, handoff_path, rollout_path, request=""):
    prompt = f"Продолжи сессию {sid} (диалог: {handoff_path}, лог: {rollout_path})"
    if request:
        prompt += REQUEST_HEADER + request
    return prompt
