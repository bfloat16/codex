from dataclasses import dataclass
from typing import Any

from scripts.fake_server.audit import ConversationAuditor
from scripts.fake_server.config import ServerConfig
from scripts.fake_server.messages import AnthropicSseWriter
from scripts.fake_server.requests import ToolCapabilities
from scripts.fake_server.responses import SseWriter

Writer = SseWriter | AnthropicSseWriter


@dataclass
class ScenarioContext:
    config: ServerConfig
    auditor: ConversationAuditor

    def shell_args(
        self,
        caps: ToolCapabilities,
        cmd: str,
        *,
        yield_time_ms: int | None = None,
        run_in_background: bool | None = None,
    ) -> dict[str, Any]:
        args: dict[str, Any] = {caps.shell_arg_key: cmd}
        if caps.shell_tool == "exec_command":
            if yield_time_ms is not None:
                args["yield_time_ms"] = yield_time_ms
            if run_in_background is not None:
                args["run_in_background"] = run_in_background
        return args
