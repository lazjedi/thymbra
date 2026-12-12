# ADR-002 — Run state machine ve idempotency

Status: Accepted

Önerilen karar: yedi run state, adım düzeyinde checkpoint ve yalnızca `idempotent` işaretli adımlarda otomatik retry.

**Context.** Bir run dakikalar, bazen günler sürer (insan adımı bekler) ve motor aradaki herhangi bir anında çökebilir. Yeniden denemenin güvenli olduğu yer motorun değil, adımın bildiği bir şeydir.

**Options.**

- Yalnızca run düzeyinde state: basit, ama çökme sonrası nerede kalındığı bilinmez.
- Adım düzeyinde state + checkpoint: kaldığı yerden devam eder, log daha ayrıntılıdır.
- Her çökmede run'ı baştan başlat: yan etkili adımlarda çift çalıştırma riski taşır.

**Decision.**

- Run state'leri: `pending`, `running`, `waiting`, `succeeded`, `failed`, `cancelled`, `skipped`. `waiting` insan girdisi veya onay beklemektir.
- Her adım tamamlanınca run log'a eklenir (append-only). Çökme sonrası motor son tamamlanan adımdan sonrasını yeniden değerlendirir.
- Çökmede `running` kalan run `failed` olur, `reason: interrupted`.
- Adımın `idempotent` varsayılanı capability'lerinden türetilir: yalnızca okuyan adım `true`, yazan veya dış etkisi olan adım `false`. Adım bu değeri açıkça geçersiz kılabilir. Otomatik retry yalnızca `true` adımlarda çalışır.
- `idempotent: false` adım yarım kaldıysa run `waiting` olur ve insana üç seçenek sunar: tekrar çalıştır, tamamlandı say, iptal et.
- Her retry aynı run içinde yeni bir `attempt` olarak loglanır.

```mermaid
stateDiagram-v2
    [*] --> pending
    pending --> running: start
    pending --> skipped: politika
    running --> waiting: insan, onay
    waiting --> running: çözüldü
    waiting --> cancelled: iptal
    running --> succeeded: bitti
    running --> failed: hata, crash
    succeeded --> [*]
    failed --> [*]
    cancelled --> [*]
    skipped --> [*]
```

Terminal durumlar succeeded, failed, cancelled ve skipped'dır. Retry run'ı yeniden açmaz: idempotent bir adım aynı run içinde yeni attempt alır ve run running kalır.

**Consequences.**

- Garanti “at-least-once, adım başına” dır. Exactly-once vaat edilmez.
- Run durumu event'lerden türetilir (ADR-006), ayrıca saklanmaz.
- Plugin'ler `idempotent` bilgisini manifest'te varsayılan olarak bildirebilir, procedure geçersiz kılabilir.

**Laz'ın kararı gereken nokta.** Varsayılan `idempotent: false` (güvenli ama daha çok insan müdahalesi) kabul mü?

-Varsayılan true olsun. Rutin başlamadan önce ajan yapılacak işlemleri önce teyit etsin ve insan bu teyidi görüp onay versin sonra akış tamamlanana kadar ajan daha fazla izne ihtiyaç duymasın.

**Karar (2026-12-10).** Varsayılan capability'lerden türetilir. İzin sorusu ADR-004'teki plan onayıyla çözülür; çökme sonrası tekrar güvenliği ayrı bir sorudur ve bu kuralla yanıtlanır.
