# ADR-012 — Agent step claiming

Status: Accepted (2026-12-13)

Karar: çekirdek agent başlatmaz (ADR-004). Bir `executor: agent` adımına sıra gelince adım `waiting` olur ve bağlı bir agent bu adımı MCP üzerinden üstlenir.

**Akış.**

1. Adım `waiting` olur, `reason: needs_agent` ve bir `needs_agent` event'i üretir.
2. MCP yüzüne bağlı bir agent bekleyen agent adımlarını listeler ve birini üstlenir (claim). Bir adımı aynı anda yalnızca bir agent üstlenebilir.
3. Agent planını sunar. Plan onayı ADR-004'e göre işler (`plan_approval: per_run | once`).
4. Onaydan sonra adım `running` olur. Agent ilerleme ve log gönderir, sonunda `outputs` ile sonucu bildirir.
5. Bağlı agent yoksa adım bekler ve kullanıcıya bildirim gider (ADR-010).

**Lease.** Üstlenme bir lease'dir: varsayılan süre 5 dakika, agent 1 dakikada bir `heartbeat` gönderir (`thymbra.toml` → `[agents]`, `docs/spec/workspace.md`). Heartbeat gelmeyen lease düşer. Lease düştükten sonra adımın yeniden üstlenilip üstlenilemeyeceği, `idempotent` kuralıyla birlikte B grubunda kararlaştırılacak (bkz. `README.md` → Açık kararlar).

Testlerde akış değişirse bu ADR revize edilir.
