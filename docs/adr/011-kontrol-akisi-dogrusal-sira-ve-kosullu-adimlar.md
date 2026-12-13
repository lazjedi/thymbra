# ADR-011 — Kontrol akışı: doğrusal sıra ve koşullu adımlar

Status: Accepted

Karar: adımlar her zaman yukarıdan aşağı, sırayla çalışır. `when:` koşulu tutmayan adım atlanır. Hiçbir adım akışı başka bir adıma atlatmaz ve döngü yoktur.

**Context.** Dallanma ve koşullar kullanıcıya büyük esneklik sağlar. Ama her yeni kontrol yapısı state machine'i, kaldığı yerden devam etmeyi, log'u ve UI'yı karmaşıklaştırır. Sınırsız bir akış dili, Markdown prosedürünü bir programlama diline dönüştürür.

**Options.**

- Doğrusal adımlar: en basit, ama "onaylanırsa yayınla, reddedilirse bildir" gibi akışlar yazılamaz.
- Sınırlı bildirimsel akış: koşullu adım, hata yönlendirmesi, insan seçimi.
- Tam akış dili: döngüler, goto, değişken atama. Güçlü, ama test ve hata ayıklaması zor; run'ın bitmesi garanti edilemez.

**Decision.**

- Her adımın bir `id`'si vardır ve yapılandırılmış `outputs` üretebilir: plugin sonucu, agent sonucu veya insan girdisi. Çıktılar run log'a yazılır.
- `when:` koşulu doğruysa adım çalışır, değilse `skipped` olur ve nedeni loglanır. Sıra hiçbir zaman değişmez.
- Koşul yalnızca kendinden önceki adımların çıktılarına ve run girdilerine bakabilir.
- Koşul dili küçük ve yan etkisizdir: karşılaştırma ile `and`, `or`, `not`. Kendi dilimizi yazmak yerine hazır bir ifade dili (örneğin CEL) değerlendirilir; Rust desteği spike'ta doğrulanır.
- İnsan adımı seçim alabilir (örneğin Onayla / Reddet). Seçim, sonraki adımların `when:` koşullarında kullanılır.
- Var olmayan bir değere bakan koşul (atlanmış adımın çıktısı, adımın üretmediği bir anahtar) hata vermez, `false` döner ve log'a bir uyarı düşer. Böylece "önceki adım atlandıysa bu da atlansın" doğal olarak çalışır.
- `on_failure: stop | continue`, varsayılan `stop`. Başka bir adıma yönlendiren hata handler'ı yoktur. `stop` ile kalan adımlar `skipped` olur (`reason: upstream_failed`). `continue` run sonucunu değiştirmez: başarısız adımı olan run `failed` biter (ADR-002).
- Paralel adım grupları, `foreach` ve hata handler'ları sonraki aşamada değerlendirilir. Format, bunları sonradan kırılmadan eklemeye uygun tutulur.

**Consequences.**

- UI düz bir liste olarak kalır; atlanan adımlar neden etiketiyle görünür ve genel ilerleme izlenen adımlara göre hesaplanır (ADR-010).
- Kaldığı yerden devam ederken koşullar log'daki çıktılardan yeniden hesaplanır. Koşullar saf olduğu için sonuç her seferinde aynıdır.
- Procedure doğrulayıcısı tanımsız adım referansı ve sonraki bir adıma bakan koşul için hata verir.
- Test matrisine koşul kombinasyonları eklenir.

**Karar (2026-12-11).** Doğrusal sıra, `when:` ile atlanabilir adımlar ve insan seçimi kabul edildi. Tam doğrusal model onay/ret akışını yazamadığı için, tam dallanma ise devam etme mantığını ve UI'yı gereksiz zorlaştırdığı için seçilmedi.

**CEL spike (2026-12-13).** `cel` crate'i (cel-rust, 0.16; eski adı `cel-interpreter`) denendi, ayrıntılar `spikes/cel/README.md` içinde.

- Tüm koşul biçimleri çalıştı: karşılaştırma, `&&`, `||`, `!`, `in [..]`, `has()`, `size()`, `startsWith()`. Sonuç her zaman `bool`.
- Mantık operatörleri kelime değil semboldür: `and`/`or`/`not` sözdizimi hatası verir. Yukarıdaki "and, or, not" ifadesi kavramı anlatır; yazım `&&`, `||`, `!` şeklindedir.
- `steps.<id>` referansları AST üzerinde ~30 satırlık bir yürüyüşle bulunur; böylece "yalnızca önceki adımlar" kuralı doğrulama anında denetlenir.
- Eksik değer ayrı bir hata türüyle (`NoSuchKey`) gelir; yukarıdaki "`false` + uyarı" kuralı doğrudan uygulanır. Açık kontrol için `has()` vardır.
- Farklı tiplerin karşılaştırması hata değil `false` verir (`inputs.count == "3"`). Bu bilinçli bir CEL kuralıdır; dokümanda yazılır.
- Sözdizimi hataları satır ve sütunla raporlanır. Derleme + değerlendirme ≈ 42 µs, yalnızca değerlendirme ≈ 1 µs.
- YAML tarafında iki tuzak çıktı: `!` ile başlayan koşul YAML tag'i, içinde `: ` geçen koşul mapping sanılır. Bu koşullar tırnak içinde yazılır; doğrulayıcı ipucu verir.

**Karar (2026-12-13).** `when:` dili CEL'dir, `cel` crate'i ile, yalnızca standart kütüphane (eklenti yok). Eksik değer dışındaki değerlendirme hataları (ör. yanlış tipe uygulanan fonksiyon) adımı `failed` yapar, `reason: condition_error`; sessizce `false` sayılmaz.
