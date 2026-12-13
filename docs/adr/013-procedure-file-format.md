# ADR-013 — Procedure file format

Status: Accepted (2026-12-13)

Karar: procedure dosyası YAML frontmatter + Markdown gövdedir. Her adım bir `##` başlığı ve hemen altında fenced bir `step` bloğudur. Blok içi standart YAML ile ayrıştırılır; bloğun dışındaki her şey serbest Markdown'dır.

**Örnek.**

````markdown
---
thymbra: 1
id: weekly-backup
schedule: "0 9 * * MON"
tz: Europe/Istanbul
---
# Haftalık yedek

## Yedeği onayla

```step
id: onay
executor: human
choice: [Onayla, İptal]
```

Disk doluluğu %90'ın altındaysa onayla.

## Yedeği al

```step
id: yedek
when: steps.onay.outputs.choice == "Onayla"
executor: plugin:shell
run: restic backup ~/Photos
```
````

**Kurallar.**

- Adım `id`'si zorunludur ve procedure içinde tekildir. Başlıktan türetilmez; başlığı değiştirmek koşulları ve run geçmişini bozmaz.
- Adım sırası, `step` bloklarının dosyadaki sırasıdır (ADR-011).
- Başlık, adımın insan için görünen adıdır. Başlık ile blok arasındaki ve bloktan sonraki Markdown, adımın açıklamasıdır; UI ve log bunu gösterir.
- Bir başlığın altında birden fazla `step` bloğu veya başlıksız blok doğrulama hatasıdır.
- Bilinmeyen alanlar doğrulama hatası verir; yazım hataları sessizce yok sayılmaz.
- Hatalar dosya, satır ve alan adıyla raporlanır.

**Neden.** Seçenek olarak madde işaretli alanlar (`- executor: human`) da değerlendirildi. Daha doğal görünse de kullanıcının kendi listeleriyle karışır, iç içe değerler için kendi sözdizimimizi gerektirir ve ayrıştırıcıyı kırılgan yapar. Fenced blok hazır YAML ayrıştırıcısıyla çalışır ve ayar ile açıklamayı kesin olarak ayırır.

**YAML ayrıştırıcısı (2026-12-13).** Üç serde tabanlı crate aynı vakalarla karşılaştırıldı (`spikes/yaml/`): `serde_norway`, `serde-saphyr`, `marked-yaml`.

- Yalnızca `serde-saphyr` hem değerlerin konumunu (`Spanned<T>`, satır ve sütun) hem de bilinmeyen alan, yanlış tip ve yinelenen anahtar hatalarının konumunu veriyor. Doğrulayıcı böylece ayrıştırmadan sonraki kontrollerde de ("`when` sonraki bir adıma bakıyor") satır numarası verebilir.
- `serde_norway`, `when: !inputs.dry_run` satırını hata vermeden boş metin olarak okudu; koşul sessizce kayboluyordu. `marked-yaml` ise serde hatalarında konum vermedi.
- `choice: [Yes, No]` üç crate'te de metin olarak kaldı (YAML 1.1'deki "Norway" sorunu yok).

**Karar (2026-12-13).** Ayrıştırıcı `serde-saphyr` 3.0'dır. Step bloğu ve frontmatter `deny_unknown_fields` ile okunur; satır numaraları bloğun Markdown dosyasındaki başlangıç satırına eklenerek raporlanır. `!` ile başlayan bir değer için doğrulayıcı kendi ipucunu gösterir (`docs/spec/procedure-format.md`).

**Sonraki adım.** Alanların tam listesi ve tipleri `docs/spec/procedure-format.md` içinde yazılır.
