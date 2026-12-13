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
