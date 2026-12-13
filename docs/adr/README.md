# Architecture Decision Records

Bu kararlar Rust çekirdeği yazılmadan önce alındı. Projenin eski çalışma adı "Rutin" / "Rutin.md" idi; metinler Thymbra adıyla güncellendi, yalnızca Laz'ın alıntılanan notları olduğu gibi bırakıldı.

Bu doküman, Thymbra çekirdeğini (Rust) yazmaya başlamadan önce kapanması gereken çekirdeği şekillendiren kararları kayıt altına alır. Bir karar Laz kabul edene kadar çekirdeğe girmez. Güncel durum aşağıdaki tablodadır.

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
| [015](015-value-interpolation.md) | Value interpolation | Accepted |
| [016](016-repository-layout-and-tooling.md) | Repository layout and tooling | Accepted |
| [017](017-daemon-ipc.md) | Daemon IPC | Accepted |
| [018](018-agent-tool-calls.md) | Agent tool calls through Thymbra | Accepted |

## Rust çekirdeğine başlama kriterleri

Çekirdeğe başlamak için tüm ADR'ler Accepted olmalı, ya da açıkça ertelenip belgelenmiş bir varsayılana bağlanmalıdır.

- [x] Tüm ADR'ler (001–018) Accepted veya belgelenmiş varsayılanla ertelenmiş
- [x] Spec'ler yazılmış: `docs/spec/` (procedure format, workspace, run log, interfaces)
- [x] Scheduling için test planı yazılmış: [`docs/testing/scheduling-test-plan.md`](../testing/scheduling-test-plan.md)
- [x] Walking skeleton senaryosu tanımlanmış: [`docs/testing/walking-skeleton.md`](../testing/walking-skeleton.md)
- [x] A-6: CLI/MCP ↔ daemon bağlantısı (ADR-017)
- [x] A-6b: daemon çalışmıyorken davranış ve oturum açılışında başlatma (ADR-017)
- [x] B grubu: agent çağrıları (ADR-018), procedure onayı ve `once` planı (ADR-004), lease (ADR-012), plugin güveni (ADR-014), shell sınırı (ADR-004, ADR-005)
- [x] CEL spike'ı: `cel` crate'i kabul (ADR-011, `spikes/cel/`)
- [x] IPC crate'i: `interprocess` kabul, üç işletim sisteminde denendi (ADR-017, `spikes/ipc/`)
- [ ] YAML crate'i: hata mesajlarında alan düzeyinde satır numarası için kaynak konumu veren bir ayrıştırıcı seçilmeli (sıra 1'in ilk işi; `serde_yaml` artık bakımda değil)
- [x] `rmcp` istemcisi: kabul, üç işletim sisteminde denendi (ADR-005, `spikes/rmcp/`)
- [ ] Açık karar C-1 (sıra 3'ten önce)

**Önerilen uygulama sırası.**

1. Workspace, procedure ve run log ayrıştırıcıları (ADR-006, ADR-007)
2. Run state machine ve append-only log, scheduler olmadan (ADR-002)
3. Fake clock'lu scheduler ve test matrisi (ADR-001)
4. CLI yüzü, daemon ve IPC (ADR-017), `plugin:shell`. Tauri'den önce kendi gerçek rutinlerinle bir süre kullanımı öneririm
5. Plugin protokolü (ADR-005)
6. Secrets store ve first-party plugin'ler: `http`, `notify`, `git` (ADR-008, ADR-009)
7. Local HTTP yüzü, token ve Origin kontrolüyle (ADR-004)
8. MCP yüzü ve `call_tool` (ADR-012, ADR-018)
9. Tauri UI: run izleme ve prosedür listesi (ADR-010)

## Açık kararlar

Yeni bir karar gerektiğinde burada listelenir; kapandığında ilgili ADR'ye işlenir ve buradan silinir.

**C-1 — Atlanan occurrence'ların kaydı (sıra 3'ten önce).** ADR-001 "atlanan occurrence log'a yazılır, sessizce kaybolmaz" diyor, run log spec'i de `run_skipped` event'ini tanımlıyor. Ama her atlanan occurrence için ayrı bir run dosyası açılırsa, `every 1m` bir rutin bir gün boyunca insan adımında beklediğinde (`overlap: skip`) 1440 dosya oluşur; bilgisayar 8 saat uyuduğunda `missed: skip` ile 480 dosya daha.

Öneri:
- `overlap` ile atlanan occurrence, yeni dosya açmaz: onu engelleyen run'ın log'una bir `occurrence_skipped` event'i eklenir (`scheduled_for`, `reason: overlap`). UI bunu o run'ın üstünde gösterir.
- `missed: skip` ile atlanan occurrence'lar her uyanışta tek bir `run_skipped` dosyasında toplanır: `reason: missed`, `count`, `first`, `last`.
- Scheduler, "zaten değerlendirildi" bilgisini bu kayıtlardan da okur; böylece aynı aralık iki kez işlenmez.
