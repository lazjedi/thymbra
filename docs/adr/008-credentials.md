# ADR-008 — Credentials

Status: Accepted

Önerilen karar: secret değerleri OS keychain'inde saklanır, workspace dosyaları yalnızca secret adlarını taşır. Tüm dosyaları şifreleme bu ADR'nin kapsamı dışındadır ve ertelenmiştir.

**Context.** Plugin'ler ve agent'lar token ile OAuth bilgisine ihtiyaç duyar. Markdown dosyaları ve log'lar git'e, senkronizasyona ve yedeğe gider. Gözetimsiz scheduler secret'a parola sormadan erişebilmelidir.

**Options.**

- Secret'ı düz dosyada tutmak: basit, ama repo ve yedek sızıntısına açık.
- Tüm workspace'i şifrelemek: düz Markdown değerini, editör uyumunu ve gözetimsiz çalışmayı bozar; anahtar kaybı veri kaybı demektir.
- OS keychain + dosyada yalnızca ad referansı.

**Decision.**

- Değerler OS keychain'inde durur: macOS Keychain, Windows Credential Manager, Linux Secret Service.
- Procedure secret'ı yalnızca adıyla anar: adımın `secrets: [github_token]` listesi ve `${{ secrets.github_token }}` referansı (ADR-015).
- Yönetim `thymbra secret set | list | rm` komutları ve UI ile yapılır. Listeleme yalnızca adları gösterir.
- MCP ve HTTP yüzleri secret değerini asla döndürmez. Agent secret'ı kullanabilir ama okuyamaz: secret yalnızca `call_tool` üzerinden yapılan çağrılara çekirdek tarafından yerleştirilir (ADR-018).
- Plugin secret'ı yalnızca adımın `secrets` listesinde bildirildiyse ve liste procedure `capabilities.secrets` tavanının içindeyse alır. İletim stdin veya ortam değişkeniyle olur, komut satırı argümanıyla olmaz.
- Çekirdek, bilinen secret değerlerini log'a yazmadan önce `***` ile maskeler.
- OAuth refresh token'larını yalnızca çekirdek yeniler ve keychain'e yazar.
- Keychain yoksa (headless Linux) yalnızca kullanıcının okuyabildiği (`0600`) bir dosyaya düşülür ve açık uyarı verilir.

**Consequences.**

- Tehdit modeli: repo, yedek, log ve agent sızıntısını önler. Aynı kullanıcıyla çalışan zararlı yazılıma karşı koruma vaat etmez.
- Şifreli export ve post-quantum şifreleme ileride eklenirse dosya başlığında sürüm ve algoritma alanı bulunur, format kırılmaz.

**Laz'ın kararı gereken nokta.** Headless ortam için `0600` dosya + uyarı yedeği kabul mü?

-kabul

**Karar (2026-12-11).** Kabul: secret değerleri OS keychain'inde; headless ortamda `0600` dosya ve açık uyarı.

**Uygulama notu (2026-12-15, adım 6a).**

- Keychain'e `keyring` crate'inin 4. sürümüyle erişilir (Linux'ta zbus üzerinden Secret Service; C kütüphanesi gerekmez). Kayıtların servis adı `thymbra`, hesap adı secret'ın adıdır.
- Keychain kayıtları listelenemediği için adlar, değerin nerede durduğu ve ayarlandığı an kullanıcı yapılandırma klasöründeki `secrets.toml` dosyasında tutulur (`0600`). Değer yalnızca keychain hiç açılamıyorsa bu dosyaya yazılır ve `thymbra secret set` uyarı verir; `THYMBRA_SECRET_STORE=file` dosyayı bilerek seçer (testler, taşınabilir kurulum).
- Secret'lar workspace'e değil kullanıcıya aittir: aynı ad her workspace'te aynı değeri verir. Procedure yine de bir secret'ı yalnızca onaylanmış `capabilities.secrets` ile alır (ADR-004).
- Değer, adımın `secrets` listesindeki adlar için adım başlarken okunur ve o andan itibaren run'ın log'unda ve çıktı dosyalarında `***` olarak maskelenir.
- Değer komut satırından alınmaz: terminalde gizli sorulur, değilse stdin'den okunur.

**Uygulama notu (2026-12-20, uygulamanın Secrets sayfası).**

- Masaüstü uygulaması değeri tek satırlık gizli bir alanda alır ve `thymbra secret set <name>` komutunun stdin'ine yazar. Değer hiçbir komut satırına girmez, daemon'dan da geçmez. Alan, diyalog kapanınca boşaltılır.
- Uygulama değeri hiç okumaz ve göstermez. `GET /secrets` yalnızca adları, değerin nerede durduğunu, ayarlandığı anı ve bu workspace'te kimin kullandığını verir.
- Birden çok satırlı değerler (ör. bir anahtar dosyası) terminalden ayarlanır.
