<p align="center">
  <img src="docs/assets/banner.jpg" alt="Retrace" width="100%" />
</p>

<h3 align="center">
  Windows 10/11 için hızlı, sade ve kesintisiz Instant Replay uygulaması.
</h3>

<p align="center">
  <a href="https://github.com/crazydurhan/retrace/releases/download/v0.1.1/Retrace-Setup-0.1.1-x64.exe">
    <img src="https://img.shields.io/badge/İndir-Retrace%20v0.1.1%20Setup%20(Windows%20x64)-5865f2?style=for-the-badge&logo=windows&logoColor=white" alt="Retrace v0.1.1 İndir" />
  </a>
  <a href="https://github.com/crazydurhan/retrace/releases/tag/v0.1.1">
    <img src="https://img.shields.io/badge/Sürüm-v0.1.1-23a55a?style=for-the-badge" alt="Sürüm v0.1.1" />
  </a>
</p>

---

**Retrace**, hantal veya kendi kendine kapanan kayıt araçlarına alternatif olarak **Rust** ve **GPU hızlandırmalı GPUI** arayüzüyle geliştirildi. Oyun oynarken veya masaüstündeyken son dakikalarınızı RAM'de tutar; atadığınız kısayola bastığınız anda FPS kaybı yaşatmadan ve diskinizi boşuna yormadan klibi kaydeder.

## Neden Retrace?

- **Oyun dışında da asla kapanmaz:** Masaüstü, tarayıcı veya oyun fark etmeksizin kesintisiz arka plan kaydı yapar.
- **Sıfır boşta SSD aşınması:** Görüntü ve ses yalnızca RAM tamponunda tutulur; diske sadece kaydettiğiniz anda yazılır.
- **Hafif ve hızlı arayüz:** Pencereyi kapattığınızda arayüz tamamen kapanır, arka planda **%0 UI GPU** kullanımıyla çalışır.
- **Anti-cheat dostu:** Oyunlara DLL enjekte etmez veya bellek kancalamaz.
- **Etkileşimli kısayol atama ve çakışma testi:** Kısayol kutusuna tıklayıp istediğiniz tuşa basmanız yeterlidir; arka plan motoru seçtiğiniz kombinasyonun boş olup olmadığını güvenle test eder.
- **Görünüm özelleştirmesi:** **Ayarlar → Görünüm** altından tema presetini, vurgu rengini, arayüz yoğunluğunu, köşe yuvarlaklığını ve panel öğelerini canlı olarak kişiselleştirebilirsiniz.
- **Otomatik HDR → SDR & Optimus desteği:** HDR açıkken soluk olmayan renklerle kaydeder; harici/dahili ekran kartlı laptoplar (RTX 5060 Laptop dahil) için uygundur.
- **Tüm ekran kartları için temel destek:** Native **NVIDIA NVENC** (`H.264 / HEVC / AV1`) ve NVIDIA, AMD, Intel uyumlu evrensel **MF HMFT** donanım kodlaması.
- **Esnek ses kaydı:** Varsayılan olarak tek kanal (Sistem + Mikrofon). İsterseniz Ayarlar'dan **Retrace 6-Kanal** çoklu ses modunu ve uygulama bazlı ses yönlendirme / hariç tutma özelliğini açabilirsiniz.
- **Dahili galeri, oynatıcı ve kırpıcı:** Kliplerinizi uygulama içinden izleyin, ses kanallarını açıp kapatın, anında kayıpsız kırpın ve tek tıkla panoya kopyalayın.
- **Kolay kurulum:** Yönetici izni (UAC) istemeden kullanıcı dizinine kurulur; kaldırma işleminde videolarınız korunur.

---

## Arayüz Önizlemeleri

<sub>*Aşağıdaki görseller, Retrace'in tasarım sistemi ve gerçek ekran yerleşimi baz alınarak hazırlanmış arayüz önizlemeleridir.*</sub>

### Kontrol Merkezi
Canlı tampon durumu, `HDR→SDR` ve `Optimus Köprüsü` rozetleri, tek tıkla süre değiştirme ve son kliplerinize hızlı erişim.

<p align="center">
  <img src="docs/assets/dashboard.jpg" alt="Retrace Dashboard Preview" width="100%" />
</p>

### Klipler, Oynatıcı ve Kayıpsız Kırpıcı
Kayıtlı kliplerinizi arayın, uygulama içinde izleyin, **Single Track (Share)** veya **Keep Separate** seçeneğiyle anında kayıpsız kırpın.

<p align="center">
  <img src="docs/assets/clips.jpg" alt="Retrace Clips and Trimmer Preview" width="100%" />
</p>

### Gelişmiş Ayarlar ve Görünüm
Günlük kullanım için **Simple**, detay isteyenler için **Advanced** görünüm; **Appearance** kişiselleştirme, kodlayıcı, 6 kanallı ses matrisi, RAM tamponu ve etkileşimli kısayol kontrolleri.

<p align="center">
  <img src="docs/assets/settings.jpg" alt="Retrace Settings Preview" width="100%" />
</p>

---

## İndirme ve Kurulum

1. [**Retrace-Setup-0.1.1-x64.exe**](https://github.com/crazydurhan/retrace/releases/download/v0.1.1/Retrace-Setup-0.1.1-x64.exe) dosyasını indirin (**48 MB**).
2. Kurulumu çalıştırın (yönetici izni gerekmez).
3. Sistem tepsisinden veya Başlat Menüsü'nden **Retrace**'i açın; **Ayarlar → Kısayollar** bölümünden istediğiniz tuş kombinasyonunu basarak atayın.

> **Sistem Gereksinimleri:** Windows 10 (2004 / Build 19041+; uygulama bazlı ses için Build 20348+) veya Windows 11 (64-bit).

---

## Yol Haritası

| Sürüm | Planlanan Özellikler |
| :--- | :--- |
| **V1.x** *(Mevcut)* | Native NVIDIA NVENC (`H.264 / HEVC / AV1`), evrensel MF HMFT, HDR→SDR, Optimus, RAM tamponu, tek/6-kanal ses, galeri, oynatıcı, kayıpsız kırpıcı, **Görünüm** özelleştirme ve etkileşimli kısayol yakalama |
| **V1.1** | Native **AMD AMF**, Native **Intel oneVPL/QSV**, **Opus** ses desteği, isteğe bağlı yönetici modu |
| **V2.0** | Linux desteği, doğal 10-bit HDR kayıt, kare hassasiyetli yeniden kodlamalı kırpma |

Ayrıntılı yol haritası için [docs/ROADMAP.md](docs/ROADMAP.md) dosyasına göz atabilirsiniz.

---

<p align="center">
  <sub>MIT / Apache-2.0 lisansı · Dinamik bağlantılı LGPL-2.1+ FFmpeg bileşenleri kullanılır.</sub>
</p>
