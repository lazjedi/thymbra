# ADR-018 — Agent tool calls through Thymbra

Status: Accepted (2026-12-13)

Karar: agent, bir agent adımı sırasında Thymbra plugin'lerini MCP yüzündeki `call_tool` aracıyla çağırır. Thymbra her çağrıda onaylı planı ve capability'leri denetler, secret'ı kendisi enjekte eder ve çağrıyı log'a yazar. Agent'ın kendi araçları Thymbra'nın denetimi dışındadır ve bu, onay ekranında açıkça söylenir.

**Context.** ADR-004 "onaylanan plan run'a özel bir izne dönüşür" diyor, ADR-008 "agent secret'ı kullanır ama okuyamaz" diyor, ADR-010 "agent'ın her araç çağrısı alt satır olarak akar" diyor. Ama agent (ör. Claude Desktop) kendi araçlarını Thymbra'dan geçmeden kullanır; MCP yüzünde de agent'ın Thymbra üzerinden iş yapabileceği bir araç yoktu. Bu üç kural uygulanamıyordu.

**Options.**

- A) Yalnızca beyan: plan onaylanır ama hiçbir şey denetlenmez. Basit, ama onay bir güvenlik kararı gibi görünüp hiçbir şeyi bağlamaz.
- B) Agent'ın kendi araçlarını sandbox'lamak: Thymbra agent'ı başlatmadığı için (ADR-004) v1'de mümkün değil.
- C) Thymbra plugin'lerini agent'a bir proxy araç olarak açmak; denetim, secret ve log bu yolda.

**Decision.** C, agent'ın kendi araçları için A ile birlikte.

- MCP aracı: `call_tool(run, step, lease, plugin, tool, args)`. Yalnızca bu istemcinin üstlendiği (ADR-012), lease'i geçerli ve planı onaylanmış adım için çalışır.
- Denetim sırası: lease geçerli mi → `plugin` adımın `capabilities.plugins` tavanında ve onaylı planda mı → `tool` planda mı → yerleşik plugin'lerde argümanlar plana uyuyor mu (`http`: ana makine `hosts` içinde; `shell`: komut planda adıyla bildirilmiş; `git`: depo yolu `write` içinde). Herhangi biri tutmazsa çağrı yapılmaz.
- Harici MCP plugin'leri, adım için başlatılırken manifest'teki `capabilities` eşlemesiyle onaylı planın yollarına (procedure tavanına değil) daraltılır (ADR-005). Argüman içeriğini Thymbra yorumlamaz.
- Plan dışı çağrı: araç bir hata döner ve adım `waiting` olur (`reason: needs_approval`, `what: plan_extension`). İnsan onaylarsa plan bu çağrıyla genişler (yine tavanın içinde kalarak) ve agent çağrıyı tekrarlar. Reddederse plan değişmez.
- Secret'lar: agent argümanlarda `${{ secrets.<name> }}` yazabilir; değer yalnızca yerleşik plugin'lerde ve adımın `secrets` listesindeyse yerleştirilir (ADR-015). Harici plugin secret'ı manifest'teki `secret_env` ile alır. Sonuçlar agent'a dönmeden önce bilinen secret değerleri maskelenir.
- Bir agent adımı boyunca her harici plugin için tek bir server süreci açılır, adım bitince veya timeout'ta süreç grubu öldürülür (ADR-005).
- Her çağrı log'a bir `tool_called` event'i olarak yazılır: plugin, araç, maskelenmiş argümanlar, sonuç durumu, süre. UI'daki agent alt satırları bu event'lerden beslenir (ADR-010).
- Çağrının `idempotent` bilgisi aracın annotation'ından gelir. Agent adımının `idempotent` varsayılanı, plandaki araçların hepsi salt okuyorsa `true`, değilse `false`'tır (ADR-002).
- **Agent'ın kendi araçları:** Thymbra bunları görmez ve durduramaz. Plan onay ekranı ve dokümanlar bunu açıkça yazar: "Bu agent'ın kendi araçları (dosya sistemi, web vb.) Thymbra'nın denetimi dışındadır; burada onayladığın yalnızca Thymbra üzerinden yapılan çağrılardır."

**Consequences.**

- Plan onayı Thymbra üzerinden yapılan işler için gerçek bir izne dönüşür; log ve canlı izleme agent'ın ne yaptığını gösterir.
- Bir işi Thymbra'nın denetimi altında yaptırmak isteyen kullanıcı, o işi bir plugin olarak sunar ve agent'a kendi araçlarını kapatmasını söyler. Bu kullanım rehberinde anlatılır.
- Gerçek agent sandbox'ı, Thymbra'nın agent başlattığı sonraki aşamaya kalır (ADR-004).

**Uygulama notu (2026-12-17, adım 8c: yerleşik plugin'ler için `call_tool`).**

- `call_tool` bu sürümde yalnızca yerleşik plugin'lere ulaşır: `shell`, `http`, `notify`, `git`. Harici plugin'ler adım 8d'de gelir. `args`, plugin'in bir adımındaki alanlardır: `shell.run` için `run` ve `env`, diğerleri için `with`. git'te `action` araçtır; `args` içinde yazılmaz.
- `shell: true` `call_tool` ile kullanılamaz: kabuğun çalıştıracağı komut planla karşılaştırılamaz.
- Denetim sırası:
  1. lease ve adımın durumu;
  2. plugin capabilities'te mi;
  3. araç ve argümanların biçimi, secret'ların yeri;
  4. çağrının plandan istediği capabilities'e uyuyor mu (shell: programın adı; http: ana makine; git: `paths.write` içinde depo);
  5. onaylı plan bunu kapsıyor mu;
  6. plugin'in kendi denetimi, sınır olarak planla (http'de planın ana makineleri, git'te planın `paths.write`'ı).

  Capabilities ya da plan dışındaki çağrı `tool_called` ile `status: denied` yazılır. Yanlış argüman `status: error` yazılır. Lease ya da durum hatasında log'a bir şey yazılmaz.
- Plan dışı çağrı önce `tool_called` (`denied`) yazar, sonra `step_waiting` yazar: `what: plan_extension` ve `extension`, çağrının istediği plan parçası.
  - İnsan `approve` ya da `reject` der; iki durumda da adım yeniden `running` olur.
  - Onaylanan genişleme plana eklenir. `plan_approval: once` ise saklı plan da genişlemiş planla değişir.
  - Reddedilen genişleme hatırlanmaz: agent aynı çağrıyı yaparsa yeniden sorulur.
  - Adım beklerken lease düşmez, timeout saymaz.
- Bir adım aynı anda tek çağrı yapar. Çağrı sürerken lease düşmez; adımın timeout'u saymaya devam eder. Lease, çağrı bitince yeniden başlar. Sebebi: `thymbra mcp` istekleri sırayla gönderir, uzun bir çağrı sürerken agent heartbeat gönderemez.
  - Çağrı sürerken `complete_step` reddedilir.
  - `fail_step`, run'ın iptali ve timeout çağrıyı durdurur.
- Secret'lar:
  - Agent adımı artık `secrets` alabilir; validator buna izin verir.
  - Değerler her çağrıda okunur. Agent'a dönen sonuçta, log'da ve çıktı dosyasında maskelenir.
  - Yerleri ADR-015'teki gibidir: shell'de `env`, git'te `token`, http'de her yer, notify'da hiçbir yer.
- `tool_called` event'ine iki alan eklendi: `message` (çağrı neden başarısız oldu ya da neden yapılmadı) ve `output_file`.
  - `args` agent'ın gönderdiği gibi yazılır; `${{ … }}` doldurulmaz.
  - Çağrının çıktısı `<step>.<attempt>.call-<n>.log` dosyasına gider. `n`, adımın kaçıncı `tool_called` event'i olduğudur.
- Çağrının timeout'u `defaults.plugin_timeout`'tur, ama agent adımının bitiş zamanını geçmez.
- IPC'ye `call_tool` metodu, `StepInfo`'ya `extension` alanı eklendi; `PROTOCOL = 5`. Bir çağrı sürerken daemon diğer istekleri karşılamaya devam eder.

**Uygulama notu (2026-12-17, adım 8d: harici plugin'ler için `call_tool`).**

- Harici bir plugin'in server'ı agent adımı boyunca açık kalır. Adımın ilk çağrısı (ya da `list_plugin_tools`) server'ı başlatır, sonraki çağrılar aynı süreci kullanır. Süreç ağacı şu durumlarda öldürülür:
  - adımı artık hiçbir agent tutmuyorsa (adım bitti, claim düştü, run bitti);
  - bir çağrısı timeout'a uğradıysa ya da durdurulduysa;
  - daemon durduysa.
- Server, manifest'in `read_args` ve `write_args`'ına onaylı planın `paths.read` ve `paths.write`'ı verilerek başlatılır; capabilities'in yolları verilmez.
  - Planın yolları değişirse (onaylanan bir genişleme, yeni bir claim'in planı) sonraki çağrı eski server'ı durdurur ve yenisini başlatır.
  - `hosts_args` capabilities'in `hosts`'unu alır, çünkü planda yalnızca http çağrılarının host'u vardır.
- Thymbra harici bir plugin'in argümanlarını okumaz. Plan aracı adıyla bildirir; plan dışı bir araç, yerleşik plugin'lerdeki gibi plan genişletmesi ister. Argümanlarda secret yasaktır; secret'lar yalnızca manifest'in `secret_env`'i ile gelir.
  - Manifest'in `secrets`'i agent adımının `secrets`'inde değilse çağrı `denied` olur.
- Güven (ADR-014) yalnızca server başlarken denetlenir. Güvenilmeyen bir plugin `denied` olur; mesaj kişiye `thymbra plugin trust <id>` komutunu söyler. Açık kalan bir server, klasörü sonradan değişse de adım bitene kadar cevap vermeye devam eder.
- Yeni IPC metodu ve MCP aracı `list_plugin_tools(run, step, lease, plugin)`. Agent, planı yazabilmek için bir plugin'in araçlarını, argümanlarının şemasını ve `readOnlyHint`'lerini buradan öğrenir.
  - Claim'den sonra, plan onaylanmadan önce çalışır.
  - Yerleşik plugin'lerin araçlarını Thymbra kendisi verir.
  - Harici bir plugin için server'ı başlatır (onaylı plan yoksa yolsuz) ve açık tutar.
  - Log'a yazılmaz. `PROTOCOL = 6`.
- Agent adımının `idempotent` varsayılanı: onaylı plandaki her çağrı, server'ının run sırasında `readOnlyHint: true` ile listelediği harici bir araca gidiyorsa `true` olur. Bu bilgi yalnızca bellekte durur; yeniden başlatmadan sonra bilinmez, adım bir insanı bekler. Yerleşik araçlar hiç sayılmaz. Çağrı başına `readOnlyHint` ayrıca kullanılmaz: çağrılar kendiliğinden tekrar denenmez, agent karar verir.
- Bir plugin adımının tek seferlik çalışması da aynı `Session` koduyla yapılır: server başlar, araç çağrılır, süreç ağacı öldürülür.
