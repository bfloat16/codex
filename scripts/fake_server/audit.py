import json
import threading
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from scripts.fake_server.common import short_hash, utc_now
from scripts.fake_server.reasoning import (
    verify_anthropic_redacted_thinking,
    verify_anthropic_thinking_signature,
    verify_openai_reasoning,
)
from scripts.fake_server.requests import ParsedRequest, extract_text_from_content


@dataclass
class AuditReport:
    req_num: int
    session_key: str
    turn_index: int
    user_prompts: list[str]
    history_digest: str
    orphan_tool_calls: list[str]
    orphan_tool_outputs: list[str]
    rewind_detected: bool
    rewind_from_turns: int | None
    rewind_to_turns: int | None
    prefix_ok: bool
    leaked_future_markers: list[str]
    leaked_interrupted_markers: list[str]
    reasoning_mode: str
    reasoning_items_received: int
    reasoning_verified_count: int
    reasoning_redacted_count: int
    reasoning_errors: list[str]
    passed: bool

    def format_inline_block(self) -> str:
        status = "PASS" if self.passed else "FAIL"
        lines = [
            "---",
            f"[FakeServer Audit: {status}] req=#{self.req_num} | mode={self.reasoning_mode} | user_turns={self.turn_index} | digest={self.history_digest}",
            f"  prompts={self.user_prompts}",
            f"  orphan_tool_calls={len(self.orphan_tool_calls)} | orphan_tool_outputs={len(self.orphan_tool_outputs)}",
            f"  reasoning_replayed={self.reasoning_items_received} | verified={self.reasoning_verified_count} | redacted={self.reasoning_redacted_count} | errors={len(self.reasoning_errors)}",
        ]
        if self.rewind_detected:
            lines.append(
                f"  REWIND DETECTED: turns {self.rewind_from_turns} -> {self.rewind_to_turns} "
                f"| prefix_ok={self.prefix_ok} "
                f"| leaked_future={len(self.leaked_future_markers)} "
                f"| leaked_interrupted={len(self.leaked_interrupted_markers)}"
            )
        elif self.leaked_interrupted_markers:
            lines.append(
                f"  WARNING: leaked_interrupted_markers={self.leaked_interrupted_markers}"
            )
        if not self.passed:
            if self.orphan_tool_calls:
                lines.append(f"  ! orphan_tool_calls={self.orphan_tool_calls}")
            if self.orphan_tool_outputs:
                lines.append(f"  ! orphan_tool_outputs={self.orphan_tool_outputs}")
            if self.leaked_future_markers:
                lines.append(f"  ! leaked_future_markers={self.leaked_future_markers}")
            if self.leaked_interrupted_markers:
                lines.append(
                    f"  ! leaked_interrupted_markers={self.leaked_interrupted_markers}"
                )
            if self.reasoning_errors:
                lines.append(f"  ! reasoning_errors={self.reasoning_errors}")
        return "\n".join(lines)

    def to_dict(self) -> dict[str, Any]:
        return {
            "req_num": self.req_num,
            "session_key": self.session_key,
            "turn_index": self.turn_index,
            "user_prompts": self.user_prompts,
            "history_digest": self.history_digest,
            "orphan_tool_calls": self.orphan_tool_calls,
            "orphan_tool_outputs": self.orphan_tool_outputs,
            "rewind_detected": self.rewind_detected,
            "rewind_from_turns": self.rewind_from_turns,
            "rewind_to_turns": self.rewind_to_turns,
            "prefix_ok": self.prefix_ok,
            "leaked_future_markers": self.leaked_future_markers,
            "leaked_interrupted_markers": self.leaked_interrupted_markers,
            "reasoning_mode": self.reasoning_mode,
            "reasoning_items_received": self.reasoning_items_received,
            "reasoning_verified_count": self.reasoning_verified_count,
            "reasoning_redacted_count": self.reasoning_redacted_count,
            "reasoning_errors": self.reasoning_errors,
            "passed": self.passed,
        }


def audit_replayed_reasoning(parsed: ParsedRequest) -> tuple[int, int, list[str]]:
    """Verify every replayed reasoning/thinking item matches the active mode's contract."""
    verified = 0
    redacted = 0
    errors: list[str] = []

    for idx, item in enumerate(parsed.replayed_reasoning):
        if parsed.reasoning_mode == "openai_encrypted":
            enc = item.get("encrypted_content")
            if not isinstance(enc, str) or not enc:
                errors.append(f"openai_encrypted item[{idx}] missing encrypted_content")
                continue
            ok, detail = verify_openai_reasoning(enc)
            if ok:
                verified += 1
            else:
                errors.append(f"openai_encrypted item[{idx}] invalid blob: {detail}")
        elif parsed.reasoning_mode == "openai_unencrypted":
            enc = item.get("encrypted_content")
            if isinstance(enc, str) and enc:
                errors.append(
                    f"openai_unencrypted item[{idx}] unexpectedly had encrypted_content"
                )
                continue
            content_text = extract_text_from_content(item.get("content"))
            summary_text = extract_text_from_content(item.get("summary"))
            if content_text.strip() or summary_text.strip():
                verified += 1
            else:
                errors.append(
                    f"openai_unencrypted item[{idx}] had empty content and summary"
                )
        elif parsed.reasoning_mode == "anthropic_encrypted":
            btype = item.get("type")
            if btype == "thinking":
                thinking = item.get("thinking")
                sig = item.get("signature")
                if not isinstance(thinking, str) or not isinstance(sig, str) or not sig:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] thinking missing signature"
                    )
                    continue
                if verify_anthropic_thinking_signature(thinking, sig):
                    verified += 1
                else:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] invalid thinking signature"
                    )
            elif btype == "redacted_thinking":
                data = item.get("data")
                if not isinstance(data, str) or not data:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] redacted_thinking missing data"
                    )
                    continue
                ok, detail = verify_anthropic_redacted_thinking(data)
                if ok:
                    verified += 1
                    redacted += 1
                else:
                    errors.append(
                        f"anthropic_encrypted item[{idx}] invalid redacted_thinking: {detail}"
                    )
        elif parsed.reasoning_mode == "anthropic_unencrypted":
            btype = item.get("type")
            if btype != "thinking":
                errors.append(
                    f"anthropic_unencrypted item[{idx}] unexpected block type `{btype}`"
                )
                continue
            sig = item.get("signature")
            if isinstance(sig, str) and sig:
                errors.append(
                    f"anthropic_unencrypted item[{idx}] unexpectedly had signature"
                )
                continue
            thinking = str(item.get("thinking", ""))
            if thinking.strip():
                verified += 1
            else:
                errors.append(
                    f"anthropic_unencrypted item[{idx}] had empty thinking text"
                )

    return verified, redacted, errors


@dataclass
class SessionAuditState:
    compaction_signature: str | None = None
    last_prompts: list[str] = field(default_factory=list)
    last_input_len: int = 0
    max_turns_seen: int = 0
    turn_markers: dict[int, set[str]] = field(default_factory=dict)
    interrupted_markers: dict[int, set[str]] = field(default_factory=dict)
    drop_once_seen: set[str] = field(default_factory=set)


class ConversationAuditor:
    def __init__(self, log_file: Path | None = None) -> None:
        self._lock = threading.Lock()
        self._req_counter = 0
        self._sessions: dict[str, SessionAuditState] = {}
        self._records: list[dict[str, Any]] = []
        self._log_file = log_file

    def next_req_num(self) -> int:
        with self._lock:
            self._req_counter += 1
            return self._req_counter

    def reset(self) -> None:
        with self._lock:
            self._sessions.clear()
            self._records.clear()

    def snapshot_records(self) -> list[dict[str, Any]]:
        with self._lock:
            return list(self._records)

    def should_drop_once(self, session_key: str, key: str) -> bool:
        with self._lock:
            state = self._sessions.setdefault(session_key, SessionAuditState())
            if key in state.drop_once_seen:
                return False
            state.drop_once_seen.add(key)
            return True

    def record_emitted_marker(
        self,
        session_key: str,
        turn_index: int,
        marker: str,
        *,
        interrupted: bool = False,
    ) -> None:
        with self._lock:
            state = self._sessions.setdefault(session_key, SessionAuditState())
            if interrupted:
                state.interrupted_markers.setdefault(turn_index, set()).add(marker)
            else:
                state.turn_markers.setdefault(turn_index, set()).add(marker)

    def audit_request(self, parsed: ParsedRequest) -> AuditReport:
        raw_input_blob = json.dumps(parsed.input_items, ensure_ascii=False)
        prompts = [prompt for _, prompt in parsed.user_turns]
        digest = short_hash(
            [
                (
                    item.get("type"),
                    item.get("role"),
                    item.get("call_id"),
                    item.get("name"),
                )
                for item in parsed.input_items
            ]
        )

        orphan_calls = sorted(parsed.all_call_ids - parsed.all_output_ids)
        orphan_outputs = sorted(parsed.all_output_ids - parsed.all_call_ids)

        with self._lock:
            state = self._sessions.setdefault(parsed.session_key, SessionAuditState())
            if parsed.api_style == "anthropic_style":
                # Start a fresh audit history when a signed summary replaces the transcript.
                first = parsed.input_items[0] if parsed.input_items else {}
                signature = (
                    first.get("signature")
                    if first.get("type") == "compaction"
                    else None
                )
                if signature and state.compaction_signature != signature:
                    state = self._sessions[parsed.session_key] = SessionAuditState()
                state.compaction_signature = signature
            prev_prompts = list(state.last_prompts)
            prev_len = len(prev_prompts)
            cur_len = len(prompts)

            rewind_detected = False
            rewind_from: int | None = None
            rewind_to: int | None = None
            prefix_ok = True
            leaked_future: list[str] = []
            leaked_interrupted: list[str] = []

            if prev_len > 0 and parsed.subagent_tag is None:
                # Rewind happened if total user turns shrank, if an existing prompt was
                # replaced, or if the same last prompt was replayed with a shorter history.
                if cur_len < prev_len:
                    rewind_detected = True
                elif cur_len == prev_len and (
                    prompts != prev_prompts
                    or len(parsed.input_items) < state.last_input_len
                ):
                    rewind_detected = True
                elif cur_len > prev_len and prompts[:prev_len] != prev_prompts:
                    rewind_detected = True

                if rewind_detected:
                    rewind_from = prev_len
                    rewind_to = cur_len
                    # Kept prefix is everything strictly before the replaced/new last turn.
                    kept_len = max(0, min(prev_len, cur_len) - 1)
                    if prompts[:kept_len] != prev_prompts[:kept_len]:
                        prefix_ok = False

                    # No marker from turns >= cur_len should remain in input!
                    for future_turn, markers in state.turn_markers.items():
                        if future_turn >= cur_len:
                            for marker in sorted(markers):
                                if marker in raw_input_blob:
                                    leaked_future.append(marker)

                    for interrupted_turn, markers in state.interrupted_markers.items():
                        if interrupted_turn >= cur_len:
                            for marker in sorted(markers):
                                if marker in raw_input_blob:
                                    leaked_interrupted.append(marker)

                    # Prune discarded future markers now that rewind occurred.
                    for t in [k for k in state.turn_markers if k >= cur_len]:
                        del state.turn_markers[t]
                    for t in [k for k in state.interrupted_markers if k >= cur_len]:
                        del state.interrupted_markers[t]

            if parsed.subagent_tag is None:
                state.last_prompts = prompts
                state.last_input_len = len(parsed.input_items)
                state.max_turns_seen = max(state.max_turns_seen, cur_len)

            (
                reasoning_verified_count,
                reasoning_redacted_count,
                reasoning_errors,
            ) = audit_replayed_reasoning(parsed)

            passed = (
                not orphan_calls
                and not orphan_outputs
                and prefix_ok
                and not leaked_future
                and not leaked_interrupted
                and not reasoning_errors
            )

            report = AuditReport(
                req_num=parsed.req_num,
                session_key=parsed.session_key,
                turn_index=cur_len,
                user_prompts=prompts,
                history_digest=digest,
                orphan_tool_calls=orphan_calls,
                orphan_tool_outputs=orphan_outputs,
                rewind_detected=rewind_detected,
                rewind_from_turns=rewind_from,
                rewind_to_turns=rewind_to,
                prefix_ok=prefix_ok,
                leaked_future_markers=leaked_future,
                leaked_interrupted_markers=leaked_interrupted,
                reasoning_mode=parsed.reasoning_mode,
                reasoning_items_received=len(parsed.replayed_reasoning),
                reasoning_verified_count=reasoning_verified_count,
                reasoning_redacted_count=reasoning_redacted_count,
                reasoning_errors=reasoning_errors,
                passed=passed,
            )

            record = {
                "ts": utc_now(),
                "api_style": parsed.api_style,
                "reasoning_mode": parsed.reasoning_mode,
                "include": parsed.include,
                "subagent": parsed.subagent_tag,
                "model": parsed.model,
                "item_counts": parsed.item_counts,
                "notifications_in_turn": len(parsed.current_turn_notifications),
                "aborts_in_turn": len(parsed.current_turn_aborts),
                "audit": report.to_dict(),
            }
            self._records.append(record)
            if self._log_file is not None:
                with self._log_file.open("a", encoding="utf-8", newline="\n") as fh:
                    fh.write(json.dumps(record, ensure_ascii=False) + "\n")

            return report
