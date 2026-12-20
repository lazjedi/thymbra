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
- Procedure onayı (2026-12-13, B-10) workspace'te değil, kullanıcı yapılandırma klasöründe (`approvals.toml`) saklanır. Anahtarı workspace yolunun hash'i + procedure `id`'si, değeri `capabilities` hash'i ve onay zamanıdır. Böylece procedure dosyasını değiştirebilen biri (senkron, git) onayı da yazamaz. Workspace taşınırsa onaylar yenilenir.
- Onay `thymbra approve-procedure <id>` komutuyla veya UI'dan verilir. Onaysız procedure `list`'te `needs_approval` görünür; zamanlanmış run'ı ilk adımdan önce `waiting` olur (`reason: needs_approval`, `what: procedure`) ve bildirim gider. `capabilities` bloğu boş olan procedure (yalnızca insan adımları) onay gerektirmez.
- Onay üç seviyelidir: procedure onayı (`capabilities` hash'ine bağlı, bir kez), run planı onayı ve adım onayı (`approval`, ADR-003).
- Plan-then-approve: agent run başlamadan yapacağı işlemleri bir plan olarak bildirir. İnsan onaylayınca plan, Thymbra'nın uyguladığı run'a özel bir izne dönüşür (yollar, ana makineler, araçlar). Akış bitene kadar ek izin istenmez.
- Plan `capabilities` tavanını yalnızca daraltabilir, aşamaz. Plan dışı bir çağrı reddedilir ve adım `waiting` olup ek onay ister. Denetim, agent'ın Thymbra plugin'lerini çağırdığı `call_tool` aracında yapılır (ADR-018).
- `plan_approval: per_run | once` procedure başına seçilir. Gözetimsiz zamanlanmış run'lar `once` ile önceden onaylanmış planı kullanır.
- `once` için karşılaştırma (2026-12-13, B-11): yeni plan onaylı planın alt kümesiyse, yani her yol onaylı bir yolun içinde, her ana makine ve her `plugin.tool` onaylı listede ise, otomatik geçer ve log'a `approved` (`by: stored`) yazılır. Daha geniş bir şey istiyorsa adım `waiting` olur ve yeniden onay ister; yeni onay saklanan planın yerini alır.
- Onay ekranları iki şeyi açıkça yazar (2026-12-13, B-9, B-14): agent'ın kendi araçları Thymbra'nın denetimi dışındadır (ADR-018), ve procedure'da `plugin:shell` adımı varsa "shell adımları senin kullanıcı yetkilerinle çalışır; `read`/`write` sınırları onlara uygulanamaz".
- Local HTTP yalnızca loopback'e bağlanır, kurulum başına bir token ister ve `Host`/`Origin` başlıklarını doğrular. Aksi halde yerel açılan herhangi bir web sayfası API'ye erişebilir.
- MCP yüzü stdio üzerinden sunulur. Thymbra'nın denetleyebildiği şey, agent'ın Thymbra araçları üzerinden yaptığı çağrılardır (`call_tool`, ADR-018); agent'ın kendi araçları bu sınırın dışındadır.

**Consequences.**

- Capability'ler Thymbra sınırında uygulanır: `call_tool` çağrılarında (ADR-018), yerleşik `http` ve `git` plugin'lerinde ve harici plugin'lerin başlatma argümanlarında. Agent'ın kendi araçları ve `plugin:shell` için yalnızca beyan niteliğinde kalır; v1'de işletim sistemi sandbox'ı yoktur. Sandbox (Linux'ta Landlock, macOS'ta sandbox profili, Windows'ta AppContainer) sonraki aşamadadır.
- Gözetimsiz agent başlatma, ancak gerçek bir sandbox hikayesi olunca eklenir.
- İzin akış boyunca açık kaldığı için agent'ın okuduğu zararlı içerik, tavan içindeki eylemleri tetikleyebilir. Capability'ler dar tutulmalıdır.

**Laz'ın kararı gereken nokta.** v1'de Thymbra'nın agent başlatmayacağı (yalnızca agent'ın Thymbra'yı çağırdığı) sınırı kabul mü?

-Böylesi güvenli olacaksa kabul.

**Karar (2026-12-10).** Kabul: v1'de Thymbra agent başlatmaz. Plan-then-approve yukarıdaki koşullarla uygulanır.

**Uygulama notu (2026-12-16, adım 7: local HTTP).**

- Token kullanıcı yapılandırma klasöründeki `http-token` dosyasındadır. Dosya yoksa daemon onu başlarken oluşturur (32 rastgele bayt, `0600`); her istekte dosyayı yeniden okur.
- `Origin` başlığı olmayan bir istek tarayıcıdan değil bir programdan gelir; token'ı doğruysa kabul edilir. `Origin` varsa yalnızca Tauri'nin origin'leri kabul edilir: `tauri://localhost`, `http://tauri.localhost`, `https://tauri.localhost`. Bu origin'lerden gelen CORS ön isteği token'sız yanıtlanır.
- UI'ın origin'inden gelen kararlar log'a `by: ui`, diğerleri `by: http` olarak yazılır.

**Uygulama notu (2026-12-16, adım 8a: plan onayı).**

- Plan, sunulduğu anda adımın capability'leriyle denetlenir (`docs/spec/interfaces.md`, *Plan format*). Tavana uymayan plan gerekçeleriyle reddedilir ve log'a hiçbir şey yazılmaz; agent yeni bir plan gönderebilir. Yollar yazıldığı gibi karşılaştırılır, `..` içeren yol reddedilir. Gerçek yolların denetimi `call_tool`'da yapılır.
- Bir claim aynı anda tek plan sunabilir. Reddedilen plan adımı başarısız yapmaz: claim yeni bir lease ile sürer (log'da `rejected`'in ardından aynı agent için yeniden `step_claimed`), agent daha dar bir plan sunabilir. Hiç plan istemeyen kişi run'ı iptal eder.
- `once` planları `approvals.toml`'da, procedure kaydının altında adım başına saklanır (`plans.<adım>`). `capabilities` değişince procedure onayı yenilenir ama planlar silinmez, çünkü yeni plan zaten güncel tavana uymak zorundadır. Saklanan planın kapsadığı plan `approved` (`by: stored`) ile geçer ve saklanan plan değişmez; bir insanın onayladığı plan ise eskisinin yerini alır.
- Yerleşik plugin araçlarının adları: `shell.run`, `http.request`, `notify.send`, `git.commit`, `git.push`.
- `thymbra show` planı gösterir. Bekleyen bir planda iki uyarıyı da yazar: agent'ın kendi araçları denetim dışıdır ve shell çağrısı varsa `read`/`write` ona uygulanmaz. `thymbra approve` bir planı onaylayınca planı aynı uyarılarla yazar.

**Uygulama notu (2026-12-20, onayları geri almak).**

- `thymbra approvals [--json]` bu workspace'in procedure onaylarını ve saklanan `once` planlarını listeler; `thymbra approvals revoke <procedure> [--plan <adım>]` birini geri alır. Masaüstü uygulamasının *Approvals* sayfası ikisini de CLI ile yapar. Geri almak MCP aracı değildir: agent bir onayı geri alamaz.
- Procedure onayı ile her saklanan plan ayrı ayrı geri alınır. Procedure onayını geri almak planlara dokunmaz.
- Procedure onayını geri almak, o onayın altında çalışan run'ları iptal eder: çalışan ya da bekleyen run'lar. Henüz başlamamış (`pending`) ya da yeni onay bekleyen run'lar iptal edilmez; onlar zaten yeni bir onay bekler. Sonraki run'lar, zamanlanmış olanlar da, yeni onay bekler (`what: procedure`). İptal run'ların olduğu yerde olmalıdır; bu yüzden `revoke` daemon'dan geçer ve gerekirse onu başlatır (`cancel` gibi).
- Bir planı unutmak hiçbir run'ı değiştirmez; adımın sonraki planı yine bir insana sorulur.
