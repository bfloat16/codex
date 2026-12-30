import uuid

from scripts.fake_server.audit import AuditReport
from scripts.fake_server.common import utc_now
from scripts.fake_server.requests import ParsedRequest
from scripts.fake_server.scenarios.context import ScenarioContext, Writer
from scripts.fake_server.writers import ClientDisconnectedError


def run_slow_stream(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    turn_marker: str,
    extra_args: list[str],
    sse: Writer,
) -> None:
    total_chunks = 30
    delay_s = context.config.chunk_delay
    if len(extra_args) >= 1:
        try:
            total_chunks = max(2, min(200, int(extra_args[0])))
        except ValueError:
            pass
    if len(extra_args) >= 2:
        try:
            delay_s = max(0.02, min(5.0, float(extra_args[1])))
        except ValueError:
            pass

    stream_tag = f"STREAM_MARKER_{uuid.uuid4().hex[:6]}"
    sse.start()
    sse.send_reasoning(
        f"Scenario slow: streaming {total_chunks} chunks ({delay_s:.2f}s each). Press Esc mid-stream to test interruption & rewind!"
    )

    chunks = [
        f"[{turn_marker}] Scenario `slow` ({total_chunks} chunks @ {delay_s:.2f}s)\n"
        "Press `Esc` RIGHT NOW to interrupt streaming halfway, then press `Esc Esc` (or `/rewind`) "
        "to rewind and re-send any prompt!\n\n"
    ]
    for i in range(1, total_chunks + 1):
        chunks.append(
            f"[{stream_tag}:chunk-{i:02d}/{total_chunks:02d}] streaming token payload...\n"
        )
    chunks.append(
        "\nStream completed without interruption!\n" + audit.format_inline_block()
    )

    sent_count = 0

    def on_sent(idx: int, _chunk: str) -> None:
        nonlocal sent_count
        sent_count = idx

    try:
        sse.stream_assistant_chunks(
            chunks, delay_s=delay_s, finish_item=True, on_chunk_sent=on_sent
        )
        sse.send_completed()
    except ClientDisconnectedError:
        # Record stream_tag as an interrupted marker so post-rewind audit verifies zero leakage!
        context.auditor.record_emitted_marker(
            parsed.session_key,
            parsed.turn_index,
            stream_tag,
            interrupted=True,
        )
        print(
            f"[{utc_now()}] [CLIENT INTERRUPTED STREAM] req=#{parsed.req_num} "
            f"closed after {sent_count}/{len(chunks)} chunks (marker={stream_tag})",
            flush=True,
        )


def run_stream_drop(
    context: ScenarioContext,
    parsed: ParsedRequest,
    audit: AuditReport,
    sse: Writer,
    *,
    drop_once: bool,
) -> None:
    drop_key = f"turn-{parsed.turn_index}:{parsed.latest_prompt}"
    if drop_once and not context.auditor.should_drop_once(parsed.session_key, drop_key):
        # Second attempt after Codex retry succeeds!
        sse.start()
        sse.send_assistant_text(
            f"[stream-drop-once] Retry succeeded after simulated mid-stream disconnect!\n"
            f"{audit.format_inline_block()}"
        )
        sse.send_completed()
        return

    drop_marker = f"DROP_MARKER_{uuid.uuid4().hex[:6]}"
    context.auditor.record_emitted_marker(
        parsed.session_key,
        parsed.turn_index,
        drop_marker,
        interrupted=True,
    )
    sse.start()
    sse.send_reasoning(
        "Scenario stream-drop: emitting partial chunks then dropping TCP socket mid-stream."
    )
    chunks = [
        f"[{drop_marker}:partial-{i:02d}/08] half-streamed content before server drop...\n"
        for i in range(1, 9)
    ]
    try:
        sse.stream_assistant_chunks(chunks, delay_s=0.12, finish_item=not sse.stream)
        if not sse.stream:
            sse.send_completed()
            return
    except ClientDisconnectedError:
        return
    print(
        f"[{utc_now()}] [SERVER SIMULATED MID-STREAM DROP] req=#{parsed.req_num} "
        f"marker={drop_marker} (closing connection without response.completed)",
        flush=True,
    )
    # Close handler socket abruptly without sending response.completed!


def run_stream_incomplete(
    context: ScenarioContext, parsed: ParsedRequest, sse: Writer
) -> None:
    inc_marker = f"INCOMPLETE_MARKER_{uuid.uuid4().hex[:6]}"
    context.auditor.record_emitted_marker(
        parsed.session_key,
        parsed.turn_index,
        inc_marker,
        interrupted=True,
    )
    sse.start()
    sse.send_reasoning(
        "Scenario stream-incomplete: streaming partial chunks then response.incomplete."
    )
    chunks = [
        f"[{inc_marker}:part-{i:02d}/06] partial output before response.incomplete...\n"
        for i in range(1, 7)
    ]
    try:
        sse.truncated = True
        sse.stream_assistant_chunks(chunks, delay_s=0.1)
        sse.send_completed()
    except ClientDisconnectedError:
        return
    print(
        f"[{utc_now()}] [SERVER SENT response.incomplete] req=#{parsed.req_num} marker={inc_marker}",
        flush=True,
    )
