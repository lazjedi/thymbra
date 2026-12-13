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

## Rust çekirdeğine başlama kriterleri

Çekirdeğe başlamak için tüm ADR'ler Accepted olmalı, ya da açıkça ertelenip belgelenmiş bir varsayılana bağlanmalıdır.

- [x] Tüm ADR'ler (001–017) Accepted veya belgelenmiş varsayılanla ertelenmiş
- [x] Spec'ler yazılmış: `docs/spec/` (procedure format, workspace, run log, interfaces)
- [x] Scheduling için test planı yazılmış: [`docs/testing/scheduling-test-plan.md`](../testing/scheduling-test-plan.md)
- [x] Walking skeleton senaryosu tanımlanmış: [`docs/testing/walking-skeleton.md`](../testing/walking-skeleton.md)
- [x] A-6: CLI/MCP ↔ daemon bağlantısı (ADR-017)
- [ ] A-6b: daemon çalışmıyorken davranış ve oturum açılışında başlatma
- [ ] B grubu kararları kapanmış veya belgelenmiş varsayılana bağlanmış (uygulama sırası 5'ten önce yeterli)
- [ ] Doğrulamalar: `when:` için CEL spike'ı (sıra 2'den önce), `rmcp` istemcisi (sıra 5'ten önce)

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

## Açık kararlar

Kodlamaya başlamadan önce kapanacak kararlar. Kapanan her karar ilgili ADR'ye veya yeni bir ADR'ye işlenir ve buradan silinir.

**A-6b — Daemon çalışmıyorken ve oturum açılışında.** Bağlantı yolu ADR-017 ile kapandı. Kalan iki soru, sıra 4'ten (CLI) önce kapanmalı:

- Daemon çalışmıyorsa: öneri, salt okuyan komutlar (`list`, `show`, `runs`, `validate`) kilidi alıp süreç içinde çalışır; run başlatan veya ilerleten komutlar (`run`, `complete`, `approve`, `reject`, `resolve`, `cancel`) ve `thymbra mcp` daemon'u arka planda kendisi başlatır. Aksi hâlde insan adımına gelen bir run, CLI kapanınca sahipsiz kalır.
- Oturum açılışı: öneri, `thymbra daemon install | uninstall` komutu işletim sisteminin kendi mekanizmasına kayıt yapar (macOS launchd, Linux systemd user unit, Windows Task Scheduler); Tauri uygulaması ilk açılışta bunu önerir.

**B grubu — plugin, agent ve MCP aşamasından önce (sıra 5–8).**

- **B-9 Agent planının denetimi.** Agent kendi araçlarını Thymbra'dan geçmeden kullanır; plan onayı ve "agent secret'ı kullanır ama okuyamaz" kuralı (ADR-004, ADR-008) şu an uygulanamıyor. Öneri: agent'ın plugin'leri Thymbra üzerinden çağırdığı bir `call_tool` MCP aracı; agent'ın kendi araçları için sınırın beyan niteliğinde olduğunun açıkça yazılması.
- **B-10 Procedure onayı.** ADR-004'teki birinci seviye onayın komutu ve saklandığı yer. Öneri: kullanıcı yapılandırma klasörü, `thymbra approve-procedure <id>`, log'da `what: procedure`.
- **B-11 `plan_approval: once` karşılaştırması.** Öneri: yeni plan onaylı planın alt kümesiyse otomatik geçer, değilse yeniden onay.
- **B-12 Lease'i düşen agent adımı.** Öneri: yeniden üstlenilmeden önce ADR-002'deki yarım adım kuralı uygulanır (`idempotent: false` ise önce insana sorulur).
- **B-13 Plugin güven hash'i.** Şu an yalnızca manifest hash'ine bağlı (ADR-014). Öneri: plugin klasörünün tamamı.
- **B-14 `plugin:shell` ve capability'ler.** v1'de sandbox olmadığı için `read`/`write` shell adımında uygulanamaz. Öneri: spec ve UI bunu açıkça söyler; sandbox sonraki aşamada.
