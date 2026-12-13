# Architecture Decision Records

Bu kararlar Rust çekirdeği yazılmadan önce alındı. Metinde geçen "Rutin" / "Rutin.md", projenin eski çalışma adıdır; ürün adı Thymbra.

Bu doküman, Rutin.md çekirdeğini (Rust) yazmaya başlamadan önce kapanması gereken çekirdeği şekillendiren kararları kayıt altına alır. Bir karar Laz kabul edene kadar çekirdeğe girmez. Güncel durum aşağıdaki tablodadır.

Kapsam: ilk aşama yalnızca desktop, mobil yok. Çekirdek ve özellik kapsamı daraltılmaz. Tek çekirdeğin üstünde üç ince yüz durur: MCP, CLI ve local HTTP. Felsefe local-first: dosyalar ve veri kullanıcıya aittir. Terimler İngilizce yazılır. Workspace'i tek cihaz çalıştırır; çok cihazlı zamanlama ve tam dosya şifreleme kapsam dışıdır.

Her ADR aynı şablonu izler: Context, Options, Decision (önerilen), Consequences ve Laz'ın vermesi gereken karar.

| ADR | Konu | Status |
| --- | --- | --- |
| [001](001-scheduling-semantics.md) | Scheduling semantics | Accepted |
| [002](002-run-state-machine-ve-idempotency.md) | Run state machine ve idempotency | Accepted |
| [003](003-human-step-ve-automated-step.md) | Human step ve automated step | Accepted |
| [004](004-agent-authorization.md) | Agent authorization | Accepted |
| [005](005-plugin-boundary.md) | Plugin boundary | Accepted |
| [006](006-run-log-schema-ve-versioning.md) | Run log schema ve versioning | Accepted |
| [007](007-single-writer-rule.md) | Single-writer rule | Accepted |
| [008](008-credentials.md) | Credentials | Accepted |
| [009](009-git-integration.md) | Git integration | Accepted |
| [010](010-v1-ui-kapsami-ve-canli-run-izleme.md) | v1 UI kapsamı ve canlı run izleme | Accepted |
| [011](011-kontrol-akisi-dogrusal-sira-ve-kosullu-adimlar.md) | Kontrol akışı: doğrusal sıra ve koşullu adımlar | Accepted |
| [012](012-agent-step-claiming.md) | Agent step claiming | Accepted |
| [013](013-procedure-file-format.md) | Procedure file format | Accepted |
| [014](014-v1-product-defaults.md) | v1 product defaults | Accepted |

## Rust çekirdeğine başlama kriterleri

Çekirdeğe başlamak için tüm ADR'ler Accepted olmalı, ya da açıkça ertelenip belgelenmiş bir varsayılana bağlanmalıdır.

- [x] Tüm ADR'ler (001–014) Accepted veya belgelenmiş varsayılanla ertelenmiş
- [x] Spec'ler yazılmış: `docs/spec/` (procedure format, workspace, run log, interfaces)
- [ ] Scheduling için test planı yazılmış (DST, uyku/uyanma, saat değişimi, örtüşme)
- [ ] Walking skeleton senaryosu tanımlanmış: bir `human` ve bir `plugin:shell` adımı, zamanlanır, çalışır, loglanır, CLI ile tamamlanır

**Önerilen uygulama sırası.**

1. Workspace, procedure ve run log ayrıştırıcıları (ADR-006, ADR-007)
2. Run state machine ve append-only log, scheduler olmadan (ADR-002)
3. Fake clock'lu scheduler ve test matrisi (ADR-001)
4. CLI yüzü ve `plugin:shell`. Tauri'den önce kendi gerçek rutinlerinle bir süre kullanımı öneririm
5. Plugin protokolü (ADR-005)
6. Secrets store ve first-party plugin'ler: `http`, `notify`, `git` (ADR-008, ADR-009)
7. Local HTTP yüzü, token ve Origin kontrolüyle (ADR-004)
8. MCP yüzü
9. Tauri UI: run izleme ve prosedür listesi (ADR-010)
