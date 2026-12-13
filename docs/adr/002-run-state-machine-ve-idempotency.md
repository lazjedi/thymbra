# ADR-002 — Run state machine ve idempotency

Status: Accepted

Önerilen karar: yedi run state, adım düzeyinde checkpoint ve yalnızca `idempotent` işaretli adımlarda otomatik retry.

**Context.** Bir run dakikalar, bazen günler sürer (insan adımı bekler) ve motor aradaki herhangi bir anında çökebilir. Yeniden denemenin güvenli olduğu yer motorun değil, adımın bildiği bir şeydir.

**Options.**

- Yalnızca run düzeyinde state: basit, ama çökme sonrası nerede kalındığı bilinmez.
- Adım düzeyinde state + checkpoint: kaldığı yerden devam eder, log daha ayrıntılıdır.
- Her çökmede run'ı baştan başlat: yan etkili adımlarda çift çalıştırma riski taşır.

**Decision.**

- Run state'leri: `pending`, `running`, `waiting`, `succeeded`, `failed`, `cancelled`, `skipped`. `waiting` insan girdisi, onay, agent veya yarım kalan adım için karar beklemektir.
- Her adım tamamlanınca run log'a eklenir (append-only). Çökme sonrası motor son tamamlanan adımdan sonrasını yeniden değerlendirir.
- Adımın `idempotent` varsayılanı capability'lerinden türetilir: yalnızca okuyan adım `true`, yazan veya dış etkisi olan adım `false`. Adım bu değeri açıkça geçersiz kılabilir. Otomatik retry yalnızca `true` adımlarda çalışır. Capability'ler uygulanamayan executor'larda varsayılan türetilmez, `false`'tur: `plugin:shell` her zaman `false` başlar (ADR-004, v1'de sandbox yok). Executor başına tam liste `docs/spec/procedure-format.md` içindedir.
- Yarım kalan adım (çekirdek çöktü, süreç öldü, bilgisayar kapandı): `idempotent: true` ise yeni bir attempt ile yeniden denenir. `idempotent: false` ise adım `waiting` olur (`reason: interrupted`) ve insana üç seçenek sunulur: tekrar çalıştır, tamamlandı say, run'ı iptal et. Run bu sırada `failed` olmaz.
- Her retry aynı run içinde yeni bir `attempt` olarak loglanır. `retry` toplam deneme sayısıdır, ilk deneme dahil.
- Run sonucu: tüm adımlar `succeeded` veya `skipped` ise run `succeeded` olur. `on_failure: continue` ile geçilen başarısız bir adım dahil, en az bir adım `failed` ise run `failed` olur. `continue` yalnızca sonraki adımların çalışmasını sağlar, sonucu değiştirmez.

```mermaid
stateDiagram-v2
    [*] --> pending
    pending --> running: start
    pending --> skipped: politika
    running --> waiting: insan, onay, yarım adım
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

**Revizyon (2026-12-13).** Yarım kalan adım kuralı tekleştirildi: önceki metin bir yerde "run `failed` olur", başka yerde "`waiting` olur" diyordu. Geçerli kural yukarıdaki maddedir: `idempotent: false` yarım adım insana sorulur. Run sonucu ve `retry` sayımı da bu revizyonla netleşti.
