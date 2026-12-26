"""`wtf-ai`: run, check and set up WTF's AI backend.

    wtf-ai serve            the HTTP API (WTF starts this itself)
    wtf-ai doctor           check every layer; --json for programs
    wtf-ai models list|get  see and download the model weights

Every status command takes --json: that output is what WTF reads, so keep its
keys stable.
"""

from __future__ import annotations

import argparse
import sys

from cuss import cli, doctor

from wtf_ai import __version__, models, settings

PORT = 8485


def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="wtf-ai", description="WTF's AI backend (part of CUSS)")
    p.add_argument("--version", action="version", version=f"wtf-ai {__version__}")
    sub = p.add_subparsers(dest="command", metavar="<command>")

    s = sub.add_parser("serve", help="run the HTTP API")
    s.add_argument("--host", default="127.0.0.1")
    s.add_argument("--port", type=int, default=PORT)
    s.add_argument("--index-dir", help="where the index lives (default: WTF's data folder)")
    s.add_argument("--parent-pid", type=int,
                   help="stop when this process ends (WTF passes its own)")

    d = sub.add_parser("doctor", help="check the GPU, torch, models and folders")
    d.add_argument("--json", action="store_true")
    d.add_argument("--index-dir")

    m = sub.add_parser("models", help="list or download model weights")
    msub = m.add_subparsers(dest="action", metavar="<action>")
    ml = msub.add_parser("list", help="what's needed and what's there")
    ml.add_argument("--json", action="store_true")
    mg = msub.add_parser("get", help="download what's missing (or the ones named)")
    mg.add_argument("keys", nargs="*", help=f"any of {', '.join(x.key for x in models.MODELS)}")
    return p


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.command == "serve":
        from wtf_ai.server import serve

        serve(args.host, args.port, settings.index_dir(args.index_dir), args.parent_pid)
        return 0
    if args.command == "doctor":
        return doctor.report(doctor.run(checks(args.index_dir)), as_json=args.json, app="wtf-ai")
    if args.command == "models":
        return models_cmd(args)
    build_parser().print_help()
    return 0


def models_cmd(args: argparse.Namespace) -> int:
    if args.action == "get":
        try:
            wanted = [models.find(k) for k in args.keys] if args.keys else list(models.MODELS)
        except KeyError as e:
            cli.fail(str(e))
            return 2
        failed = 0
        for m in wanted:
            if m.present():
                cli.ok(f"{m.repo}: there already")
                continue
            try:
                models.get(m, log=cli.step)
                cli.ok(f"{m.repo}: done")
            except models.Gated as e:
                cli.warn(str(e))
                failed += 1
            except Exception as e:  # one failed download mustn't stop the rest
                cli.fail(f"{m.repo}: {e}")
                failed += 1
        return 1 if failed else 0
    rows = [m.status() for m in models.MODELS]
    if getattr(args, "json", False):
        cli.emit_json({"models_root": str(settings.models_root()), "models": rows})
        return 0
    cli.say(f"Models in {settings.models_root()}")
    for r in rows:
        mark = cli.style("there", "green") if r["present"] else cli.style("missing", "yellow")
        gate = " (gated)" if r["gated"] else ""
        cli.say(f"  {mark:<16} {r['purpose']:<22} {r['repo']}{gate}  {r['licence']}")
    return 0


def checks(index_dir: str | None) -> list:
    """The doctor's checks, in order."""
    from cuss.doctor import FAIL, PASS, WARN, Result

    def models_check() -> list[Result]:
        out = []
        for m in models.MODELS:
            if m.present():
                out.append(Result(f"models.{m.key}", "Models", PASS, f"{m.purpose}: {m.repo}"))
            else:
                out.append(Result(f"models.{m.key}", "Models", WARN,
                                  f"{m.purpose}: {m.repo} isn't downloaded",
                                  fix=f"wtf-ai models get {m.key}"))
        return out

    def token_check() -> Result:
        if models.has_token():
            return Result("hf.token", "Hugging Face", PASS, "Logged in (for the gated models)")
        gated = ", ".join(m.purpose.lower() for m in models.MODELS if m.gated)
        return Result("hf.token", "Hugging Face", WARN, f"Not logged in: no {gated}",
                      fix="Accept the model's conditions on huggingface.co, then `hf auth login`")

    def index_check() -> Result:
        return doctor.check_dir_writable(settings.index_dir(index_dir), "index.dir", "Index",
                                         create=True)

    def torch_check() -> list[Result]:
        try:
            import torch  # noqa: F401
        except ImportError:
            return [Result("torch.import", "PyTorch", FAIL, "torch isn't installed",
                           fix="In WTF's ai/ folder: uv sync --extra cu132 (cu126 for drivers "
                               "older than 580)")]
        return doctor.check_torch("or use --extra cu126 for an older driver")

    return [
        doctor.check_platform,
        lambda: doctor.check_python((3, 12)),
        lambda: doctor.check_gpu(min_vram_gb=8),
        torch_check,
        models_check,
        token_check,
        index_check,
    ]


if __name__ == "__main__":
    sys.exit(main())
