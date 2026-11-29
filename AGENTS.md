# Project rules

## Test model

Every live test of the patched Antigravity CLI (`agy -p ...`) runs with the low-cost
model, never the default. Pass the model explicitly on each invocation:

```bash
agy --model gemini-3.8-flash-low -p "Say OK" --print-timeout 40s
```

The default model is expensive and slow; the low model answers the same smoke test
(one short response) and keeps the apply/test loop fast. Use another model only when
the test is specifically about that model, and say so in the report.

## Live-test protocol

- Never test an intermediate binary state: after every apply, verify the intended
  prompt text or gate bytes in the binary before running `agy`.
- A `print timeout` is a failure, not a maybe: read the newest
  `~/.gemini/antigravity-cli/log/cli-*.log` and report the exact server error
  (`RESOURCE_EXHAUSTED`, location, model unavailable, etc.).
- No bare `rg`/`grep -r` over scratch trees; bound every command with `timeout`.
