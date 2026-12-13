# ADR-004 — Agent authorization

Status: Accepted

Önerilen karar: deny-by-default `capabilities` bloğu, adım düzeyinde `approval: none | before | after` (ADR-003) ve v1'de yalnızca agent'ın Thymbra'e istemci olarak bağlanması. Thymbra'nın agent başlatması sonraki aşamaya kalır.

**Context.** Zamanlandırılmış ve gözetimsiz agent çalıştırma, sistemin en riskli parçasıdır. Thymbra yalnızca kendi sınırından geçen çağrıları denetleyebilir. Bir dış agent'ın kendi araçlarını sandbox'layamaz.

**Options.**

- Agent'a tam güven: başlatan sürecin yetkilerini miras alır.
- Procedure'da bildirilen allowlist + onay kapıları.
- Her eylemde insan onayı: güvenli ama otomasyonu öldürür.

**Decision.**

- Procedure bir `capabilities` bloğu bildirir (okunabilir/yazılabilir yollar, ağ ana makineleri, aracı çağırılabilir plugin'ler). Bildirilmeyen her şey reddedilir.
- Blok değişince (hash) kayıtlı onay geçersiz olur ve ilk çalıştırma insan onayı bekler.
- Onay üç seviyelidir: procedure onayı (`capabilities` hash'ine bağlı, bir kez), run planı onayı ve adım onayı (`approval`, ADR-003).
- Plan-then-approve: agent run başlamadan yapacağı işlemleri bir plan olarak bildirir. İnsan onaylayınca plan, Thymbra'nın uyguladığı run'a özel bir izne dönüşür (yollar, ana makineler, araçlar). Akış bitene kadar ek izin istenmez.
- Plan `capabilities` tavanını yalnızca daraltabilir, aşamaz. Plan dışı bir çağrı reddedilir ve adım `waiting` olup ek onay ister.
- `plan_approval: per_run | once` procedure başına seçilir. Gözetimsiz zamanlanmış run'lar `once` ile önceden onaylanmış planı kullanır; plan değişirse onay yenilenir.
- Local HTTP yalnızca loopback'e bağlanır, kurulum başına bir token ister ve `Host`/`Origin` başlıklarını doğrular. Aksi halde yerel açılan herhangi bir web sayfası API'ye erişebilir.
- MCP yüzü stdio üzerinden sunulur. Agent'ın yapabildiği şey, çağırdığı Thymbra araçlarıyla sınırlıdır.

**Consequences.**

- Capability'ler Thymbra sınırında uygulanır. Agent'ın kendi araçları için yalnızca bildirimsel/uyarı niteliğinde kalır. Bu sınır dokümanda açıkça yazılmalıdır.
- Gözetimsiz agent başlatma, ancak gerçek bir sandbox hikayesi olunca eklenir.
- İzin akış boyunca açık kaldığı için agent'ın okuduğu zararlı içerik, tavan içindeki eylemleri tetikleyebilir. Capability'ler dar tutulmalıdır.

**Laz'ın kararı gereken nokta.** v1'de Thymbra'nın agent başlatmayacağı (yalnızca agent'ın Thymbra'yı çağırdığı) sınırı kabul mü?

-Böylesi güvenli olacaksa kabul.

**Karar (2026-12-10).** Kabul: v1'de Thymbra agent başlatmaz. Plan-then-approve yukarıdaki koşullarla uygulanır.
