# Retrace — Sistem ve Ürün Tasarım Dokümanı

> **Durum:** Kullanıcı Onayı Bekliyor  
> **Tarih:** 2026-12-22  
> **Hedef Platform:** Windows 10 (2004+ / Process Loopback için 21H2+ Build 20348) ve Windows 11 x86_64 *(çekirdek katmanlar ileride Linux desteğine hazır modüler yapıda)*  
> **Birincil Donanım Test Hedefi:** NVIDIA GeForce RTX 5060 Laptop (Blackwell — Hybrid/Optimus GPU topolojisi dahil, H.264 / HEVC / AV1) + tüm GPU'lar (NVIDIA/AMD/Intel) için evrensel HMFT tabanı  
> **Teknoloji Yığını:** Rust + GPUI (`gpui` / `gpui-kit`, DirectX 11) + LGPL FFmpeg medya katmanı + Inno Setup Windows kurulumu

---

## 1. Amaç ve Motivasyon (Intent & Why)

Mevcut GPU üreticilerinin "Alt+F10" (Instant Replay) araçları günlük kullanımda ciddi sorunlar yaşatıyor:
- **AMD ReLive:** Kısayola basıldığında tutarsız çalışıyor (bazen alıyor, bazen sessizce almıyor), geri bildirimi zayıf ve oyunlarda performans (FPS) düşüşü yaşatıyor.
- **NVIDIA ShadowPlay / NVIDIA App:** Arayüzü hantal ve yavaş, özelleştirme alanı sınırlı; özellikle oyun dışında sürekli kayıt alınmak istendiğinde (çoğunlukla tarayıcı/Spotify/Netflix gibi DRM/HDCP tetikleyicileri sebebiyle) Instant Replay kendi kendine sessizce kapanıyor.

**Retrace**, bu boşluğu doldurmak için tasarlanan yeni nesil bir Windows Instant Replay uygulamasıdır:
- **Günlük kullanımda zahmetsiz** (Setup ile kur, çalıştır, Alt+F10'a bas),
- **Ayar derinliğinde ve kararlılıkta OBS Studio kalitesinde**,
- **Arayüz hızında ve hafifliğinde Discord Phoenix (Rust + GPUI) seviyesinde**,
- **Tüm GPU üreticilerini (NVIDIA, AMD, Intel) destekleyen** ve oyunlarda sıfıra yakın FPS kaybı hedefleyen,
- **Dahili Klip Galerisi, donanım hızlandırmalı Video Oynatıcı ve anlık Kırpıcı** içeren profesyonel bir masaüstü uygulaması.

---

## 2. Hedefler, Kapsam Dışı (Non-Goals) ve Başarısızlık Kriterleri (Anti-Goals)

### Hedefler (V1)
1. **Sıfıra Yakın FPS Kaybı & Hybrid/Optimus Laptop Desteği:** Tek adaptörlü sistemlerde (masaüstü PC / MUX açık laptop / harici dGPU monitör) yakalama → renk/ölçekleme → kodlama tamamen aynı D3D11 GPU belleğinde sıfır kopya akar. Optimus/hibrit laptoplarda (ör. iGPU ekrana bağlı + RTX 5060 dGPU) yakalama adaptörü ile kodlama adaptörü otomatik algılanır ve güvenli cross-adapter aktarımı (veya WGC fallback) ile çökmeden çalışır.
2. **Otomatik HDR → SDR Renk Düzeltmesi:** Windows HDR veya Auto HDR açık monitörlerde `IDXGIOutputDuplication::DuplicateOutput1` (FP16 `R16G16B16A16_FLOAT`) + Windows SDR beyaz seviyesi (`DISPLAYCONFIG_GET_SDR_WHITE_LEVEL`) + hafif bir D3D11 HLSL ton eşleme shader'ı ile soluk/patlak görüntü olmadan doğru renkli 8-bit NV12 SDR kayıt alınır.
3. **Tüm GPU Üreticileri Desteği (V1 + V1.1 Yol Haritası):**
   - **V1:** NVIDIA, AMD ve Intel kartların tamamında anında çalışan **Windows Media Foundation Hardware MFT (HMFT)** evrensel tabanı + **Native NVIDIA NVENC (`nvEncodeAPI64.dll`)** (H.264 / HEVC / AV1 — RTX 5060 Laptop üzerinde canlı doğrulanacak).
   - **V1.1 *(yol haritasında zorunlu kayıtlı)*:** Aynı `VideoEncoder` trait'i ve yetenek tarayıcısı üzerinden **Native AMD AMF (`amfrt64.dll`)** ve **Native Intel oneVPL/QSV (`libvpl`)** backend'leri (gerçek AMD/Intel donanım testleriyle açılacak; V1'de bu kartlar HMFT ile zaten tam çalışır).
4. **Oyun Dışı Dahil Kesintisiz Tek Monitör Kaydı:** Kullanıcının seçtiği monitör (varsayılan ana monitör) oyun ve masaüstünde kullanıcı kapatmadıkça sürekli tamponlanır. DRM/HDCP penceresi, Alt+Tab, çözünürlük/Hz değişimi, UAC ekranı veya uyku/uyanma sonrası motor kendi kendine kapanmaz, otomatik toparlanır.
5. **Sıfır SSD Aşınması:** Sıkıştırılmış video/ses paketleri yalnızca RAM'de GOP-hizalı halka tamponda (Ring Buffer) tutulur; disk yazımı yalnızca kaydetme kısayolu tetiklendiğinde gerçekleşir.
6. **Anti-Cheat Güvenli Yakalama:** Oyun süreçlerine DLL enjeksiyonu veya DirectX/Vulkan `Present` hook'u yapılmaz (Vanguard, VAC Trusted Mode, EAC, BattlEye uyumlu).
7. **OBS Kalitesinde Ayar Şeması:** Varsayılan **Basit** mod + tek tıkla **Gelişmiş (OBS)** mod (video, encoder, rate control, preset/tuning, çok kanallı ses, tampon, kısayol, bildirim).
8. **Esnek Ses Mimarisi:** Varsayılan olarak **tek karışık ses kanalı** (Sistem + Mikrofon); Ayarlar sekmesinden **OBS tarzı çok kanallı (6 kanala kadar)** ve **uygulama bazlı ses (WASAPI Process Loopback)** açılabilir.
9. **Güvenilir Kısayol ve Net Geri Bildirim:** `Alt+F10` (özelleştirilebilir) basıldığında tıklamaları geçiren, odağı çalmayan şeffaf köşe bildirimi + hafif onay sesi (özel tam ekran için ses + Windows Toast yedeği).
10. **Klip Galerisi + Dahili Video Oynatıcı + Anlık Kayıpsız Kırpıcı (V1):** Kaydedilen klipler küçük resimlerle listelenir, Microsoft Store HEVC/AV1 eklentisi gerekmeden D3D11VA donanım çözmeyle Retrace içinde oynatılır, çok kanallı ses kutucukları açılıp kapatılabilir ve anlık kayıpsız GOP-hizalı kırpma + seçili ses kanallarını **ayrı koruma** veya **Discord için tek stereo kanala birleştirme (downmix)** dışa aktarımı yapılır.
11. **Oyun Sırasında %0 UI GPU Tüketimi:** Pencere sistem tepsisine kapatıldığında GPUI süreci/penceresi tamamen sonlanır; arka planda yalnızca izole `retrace-engine.exe` çalışır.
12. **Profesyonel Windows Kurulumu (Setup):** Discord / Medal.tv tarzı kullanıcı dizinine kurulan (`%LocalAppData%\Programs\Retrace`), Başlat Menüsü kısayolu, isteğe bağlı Windows ile otomatik başlatma ve temiz kaldırıcı içeren Inno Setup kurulum paketi.

### Kapsam Dışı (V1 Non-Goals)
- Canlı yayın (RTMP/SRT/Twitch/YouTube).
- Bulut klip yükleme, hesap/giriş ekranı, sosyal akış veya telemetri.
- Tam katmanlı video kurgu aracı (efekt, geçiş, metin) ve kare-hassas (re-encode) kırpma *(V1'de anlık kayıpsız GOP kırpma vardır; kare-hassas GPU yeniden kodlamalı kırpma V2'ye bırakılır)*.
- Gerçek 10-bit HDR (P010 / PQ / BT.2020) kayıt ve oynatma *(V1'de otomatik HDR→SDR düzeltmesi vardır; 10-bit HDR V2'ye bırakılır)*.
- Tek pencere yakalama veya çoklu monitörde aktif monitörü otomatik takip *(V1 seçili tek monitör odaklıdır)*.
- Native AMD AMF ve Native Intel oneVPL kodlayıcıları *(V1'de AMD ve Intel kartlar Media Foundation HMFT ile çalışır; native AMF ve oneVPL **V1.1 zorunlu yol haritasına** alınmıştır)*.
- Linux ve macOS yakalama/kodlama implementasyonları *(çekirdek trait sınırları hazır kurulur; V2+'da eklenir)*.
- Oyun içi DLL-enjekte overlay / FPS sayacı.

### Başarısızlık Kriterleri (Anti-Goals)
- Oyunlarda hissedilir FPS düşüşü veya frame-pacing takılması (stutter).
- Kısayola basıldığında kaydın alınıp alınmadığının belirsiz kalması veya sessiz başarısızlık.
- Kayıt motorunun DRM, Alt+Tab, çözünürlük değişimi veya sürücü olayı yüzünden kendi kendine kapanması.
- HDR açık monitörde soluk/patlak renkli klip çıkması.
- Pencere kapalıyken arayüzün GPU/RAM tüketmeye devam etmesi veya pencerenin geç açılması (>200 ms).
- Kayıt anında çökme nedeniyle bozuk/açılamayan video dosyası oluşması.

---

## 3. Teknik Kısıtlar ve Varsayımlar

- **İşletim Sistemi:** Windows 10 (2004 / Build 19041+) ve Windows 11 x86_64. Uygulama bazlı ses yakalama (**WASAPI Process Loopback**) çalışma zamanında işletim sistemi derleme numarasını kontrol eder ve **Windows 10 21H2+ (Build 20348+ / Win10 22H2 / Win11)** üzerinde etkinleşir; daha eski Win10 sürümlerinde yalnızca bu özellik kullanıcıya açıklama ile devre dışı bırakılır, sistem sesi + mikrofon normal çalışmaya devam eder.
- **Yetki Modeli (UIPI):** V1 tamamen standart kullanıcı yetkisinde (**Medium Integrity**, yönetici izni/UAC gerektirmez) çalışır. Global kısayol `RegisterHotKey` + çakışma uyarısı (ShadowPlay/ReLive `Alt+F10` tutuyorsa bildirme) ve `WM_INPUT` yedeği ile çalışır. Yönetici (Administrator) olarak çalıştırılan özel oyunların üstünde düşük seviye kısayol yakalamak için gereken Task Scheduler yükseltme + Named Pipe DACL + UI de-elevation akışı **V1.1**'e bırakılmıştır.
- **Rust Ekosistemi:** Cargo workspace, güncel stable Rust (`rustc 1.100+`).
- **Arayüz:** Bağımsız `gpui` (Apache-2.0) + `gpui-kit` (Windows DirectX 11 backend).
- **Lisans Uyumu:** Retrace kaynak kodu MIT/Apache-2.0; gömülü FFmpeg kütüphaneleri yalnızca dinamik bağlantılı **LGPL-2.1+** derlemesi olarak paketlenir (`--disable-gpl`, `--disable-nonfree`; x264/x265 dahil edilmez).
- **Anti-Cheat Kuralı:** Oyun süreçlerine hiçbir biçimde bellek okuma/yazma, DLL enjeksiyonu veya grafik API hook'u yapılmaz.
- **Geliştirme ve Doğrulama Ortamı Notu:** Bu bulut geliştirme ortamı Linux (`x86_64-unknown-linux-gnu`) olduğundan, platformdan bağımsız crate'ler (`retrace-core`, `retrace-config`, `retrace-buffer`, `retrace-ipc`, `retrace-gallery`, sahte/mock pipeline testleri) burada doğrudan `cargo test` ile doğrulanacaktır. Windows crate'leri cross-target derleme kontrolü ve kullanıcının **RTX 5060 Laptop (Windows)** makinesinde canlı donanım doğrulamasıyla test edilecektir.

---

## 4. Değerlendirilen Yaklaşımlar ve Seçim

Ön araştırmada **CPU yazılım kodlama** (FPS kaybı) ve **Vulkan Video Encode** (Windows'ta Intel/AMD/NVIDIA sürücü tutarsızlığı) elendi. Kalan üç yaklaşım karşılaştırıldı:

| Yaklaşım | Özet | Artıları | Takasları |
|---|---|---|---|
| **Yaklaşım 1:** Saf Windows + Saf Rust (Media Foundation HMFT + Saf Rust Mux/Player) | Tüm capture/encode/decode Windows MF; harici DLL yok | Tek minik `.exe` (~15 MB), sıfır harici bağımlılık | Üreticiye özel derin OBS ayarları kısıtlı; Windows'ta HEVC/AV1 oynatma için Microsoft Store codec eklentisi gerekir |
| **Yaklaşım 2 (SEÇİLDİ):** Hibrit OBS-Sınıfı Mimari (Saf Rust D3D11 + 2 Katmanlı Encoder [Native NVENC + HMFT; V1.1'de AMF/oneVPL] + LGPL FFmpeg Mux/Player/Trim) | Sıfır-kopya D3D11 yakalama ve üretici native kodlayıcılar Rust'ta; mux/decode/trim LGPL FFmpeg'de; izole Daemon + GPUI + Inno Setup | Gerçek OBS ayar derinliği, sıfır-kopya performans, tüm GPU'larda HMFT garantisi, her PC'de eklentisiz HEVC/AV1 oynatma, çökme korumalı fMP4/MKV, profesyonel Windows Setup | ~35–50 MB LGPL FFmpeg DLL'leri paketlenir; native AMF ve oneVPL V1.1'e aşamalanır |
| **Yaklaşım 3:** Tam FFmpeg Medya Motoru + Rust/GPUI | Encode dahil tüm medya hattı FFmpeg | Tek kütüphane, hızlı başlangıç | FFmpeg D3D11 zero-copy yolunda Intel QSV (`hwmap`), AMD AMF yavaş yol ve NVIDIA CUDA context takılma riskleri |

**Seçim:** Kullanıcı **Yaklaşım 2**'yi ve Discord/Medal tarzı **Setup kurulumlu** dağıtımı seçti.

---

## 5. Sistem Mimarisi

### 5.1 Süreç İzolasyonu (`retrace-engine.exe` + Talep Üzerine `retrace-ui.exe`)

```mermaid
flowchart LR
    subgraph Engine["retrace-engine.exe (Arka Plan + System Tray)"]
        CAP["Monitör Yakalama\nDXGI DDA1 (FP16/BGRA)\n+ WGC Fallback"]
        HDR["GPU D3D11 Pipeline\nHLSL HDR->SDR ToneMap\n+ VideoProcessor NV12/Scale"]
        ENC["VideoEncoder Trait\nV1: NVENC Native + MF HMFT\nV1.1: AMD AMF + Intel oneVPL"]
        AUD["WASAPI Audio\nDefault: Tek Kanal Mix\nAdv: 6-Track + Process Loopback"]
        RB["GOP-Hizalı\nRAM Ring Buffer"]
        MUX["LGPL FFmpeg Muxer\nfMP4 / MKV Writer"]
        HK["RegisterHotKey +\nŞeffaf Köşe Bildirimi +\nOnay Sesi"]
        IPC_S["Named Pipe IPC\n\\\\.\\pipe\\retrace-ipc"]

        CAP --> HDR --> ENC --> RB
        AUD --> RB
        HK -- "Alt+F10 (O(1) Arc Snapshot)" --> RB
        RB -- "Async Flush Thread" --> MUX
        IPC_S <--> RB
        IPC_S <--> CAP
    end

    subgraph UI["retrace-ui.exe (GPUI / DirectX 11 — Talep Üzerine)"]
        DASH["Kontrol Merkezi\n& Canlı Telemetri"]
        GAL["Klip Galerisi +\nD3D11VA Oynatıcı +\nKayıpsız Kırpıcı"]
        SET["OBS Seviyesi\nAyarlar Paneli"]
        IPC_C["Named Pipe IPC Client"]
        DASH --- IPC_C
        GAL --- IPC_C
        SET --- IPC_C
    end

    IPC_C <== "IPC Mesajlaşma" ==> IPC_S
```

**Neden iki izole süreç?**
1. **Oyun sırasında %0 UI GPU tüketimi:** Pencere tepsiye kapatıldığında `retrace-ui.exe` tamamen kapanır; D3D11 UI yüzeyi ve GPUI RAM'i sıfırlanır. System Tray ve kısayol `retrace-engine.exe` içinde yaşar.
2. **OBS-seviyesi kararlılık:** Arayüzde klip izlerken/kırparken bir sorun yaşansa bile arkadaki tamponlama asla durmaz.
3. **Anında açılış:** Tray'den tıklandığında `retrace-ui.exe` GPUI ile <100 ms'de açılıp Named Pipe'tan canlı durumu çeker.

### 5.2 Cargo Workspace Yapısı

```text
retrace/
├── Cargo.toml                        # Workspace manifest
├── crates/
│   ├── retrace-core/                 # Platform bağımsız trait'ler, PTS/DTS saat tipleri, paket & hata türleri
│   ├── retrace-config/               # OBS-seviyesi ayar şeması (TOML), migrasyon, doğrulama, Simple/Advanced profiller
│   ├── retrace-buffer/               # GOP-hizalı RAM Ring Buffer (süre + MB limiti, O(1) Arc snapshot, ses hizalama)
│   ├── retrace-ipc/                  # Engine <-> UI protokolü (komutlar, canlı telemetri, olaylar; Named Pipe / Unix Socket)
│   ├── retrace-capture-win/          # Seçili monitör yakalama: DXGI DDA1 (HDR FP16/SDR BGRA) + WGC fallback + HLSL HDR->SDR + D3D11 VideoProcessor + Optimus/cross-adapter köprüsü + otomatik toparlanma
│   ├── retrace-encode-win/           # VideoEncoder trait + GPU Prober: V1 MF HMFT (NV/AMD/Intel) & Native NVENC (H.264/HEVC/AV1); V1.1 modül iskeletleri: amf.rs, onevpl.rs
│   ├── retrace-audio-win/            # WASAPI loopback, mikrofon, Process Loopback (include + tek-ağaç exclude), tek/çok kanal mikser, AAC encode
│   ├── retrace-media/                # LGPL FFmpeg sarmalayıcı: fMP4/MKV çok kanallı muxer, D3D11VA hardware decoder, thumbnail, kayıpsız kırpıcı (+ opsiyonel ses downmix)
│   ├── retrace-gallery/              # Klip klasörü tarama, metadata & thumbnail önbelleği, arama/filtre
│   ├── retrace-engine/               # Arka plan binary'si: orkestrasyon, System Tray, global kısayol, şeffaf bildirim hapı, onay sesi
│   └── retrace-ui/                   # GPUI + gpui-kit arayüz binary'si: Kontrol Merkezi, Klip Galerisi/Oynatıcı/Kırpıcı, Ayarlar
├── installer/                        # Inno Setup (.iss) betiği, LGPL FFmpeg DLL toplama ve lisans paketi
└── docs/
    └── ROADMAP.md                    # V1.1 zorunlu kalemleri (Native AMD AMF, Native Intel oneVPL, opsiyonel Elevated Task Scheduler modu) ve V2 (Linux, 10-bit HDR, kare-hassas kırpma)
```

### 5.3 Video Yakalama, HDR→SDR Ton Eşleme ve Optimus Laptop Topolojisi

- **Hedef:** Kullanıcının seçtiği **tek monitör** (varsayılan ana monitör; Ayarlar > Video'dan monitör listesiyle seçilebilir).
- **Yakalama & HDR Algılama:**
  - `IDXGIOutput5::DuplicateOutput1` ile monitörün renk uzayı (`DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020` / `G10_NONE_P709`) kontrol edilir.
  - **SDR Monitör:** `BGRA8` → `ID3D11VideoProcessor` ile doğrudan GPU'da `NV12` + hedef çözünürlüğe ölçekleme (sıfır kopya).
  - **Windows HDR / Auto HDR Açık Monitör:** `R16G16B16A16_FLOAT` (scRGB FP16) yakalanır → `DISPLAYCONFIG_GET_SDR_WHITE_LEVEL` okunur → hafif bir **D3D11 HLSL Compute/Pixel Shader** ile SDR beyaz seviyesine göre ACES/Reinhard/clipping-free ton eşleme + sRGB gamma dönüşümü uygulanır → `ID3D11VideoProcessor` ile `NV12` üretilir.
- **Hybrid / Optimus Laptop Desteği (ör. RTX 5060 Laptop):**
  - Yakalama adaptörü (`capture_adapter` — seçili monitöre bağlı DXGI adaptörü) ile kodlama adaptörü (`encode_adapter` — ör. NVIDIA RTX 5060) karşılaştırılır.
  - **Aynı adaptör** (masaüstü PC / MUX / harici dGPU monitör): Tek `ID3D11Device` üzerinde %100 sıfır kopya.
  - **Farklı adaptör** (Optimus dahili panel iGPU'da, kodlama RTX 5060 NVENC'te): D3D11 cross-adapter paylaşımlı kaynak (`D3D11_RESOURCE_MISC_SHARED_NTHANDLE` veya çift tamponlu NV12 staging aktarımı) ile çökmeden aktarılır; ayrıca kullanıcı isterse Ayarlar'dan doğrudan monitörün bağlı olduğu GPU'yu (ör. iGPU HMFT) seçebilir.
- **Kesintisiz Toparlanma (Supervisor):**
  - DRM/HDCP içerikte Windows ilgili pencereyi siyah çerçeve verir; **Retrace motoru ASLA kapanmaz**.
  - `DXGI_ERROR_ACCESS_LOST`, Alt+Tab, tam ekran mod değişimi, çözünürlük/Hz değişimi, UAC ekranı veya `DXGI_ERROR_DEVICE_REMOVED` durumunda 100–500 ms backoff ile kendini yeniden başlatıp yeni IDR keyframe isteyerek kaydı sürdürür.
  - Statik masaüstünde (kare gelmediğinde) yüksek hassasiyetli `QueryPerformanceCounter` (QPC) frame pacer son GPU texture'ını hedef FPS'te besleyerek sabit kare akışı sağlar.

### 5.4 İki Katmanlı GPU Donanım Kodlama (`retrace-encode-win`)

Başlangıçta **GPU Yetenek Tarayıcısı** tüm DXGI adaptörlerini ve desteklenen donanım kodlayıcılarını (H.264 / HEVC / AV1) tarar:

1. **V1 — Evrensel Taban & Otomatik Yedek: Windows Media Foundation HMFT**
   - `IMFDXGIDeviceManager` üzerinden doğrudan `ID3D11Texture2D` (NV12) alır.
   - **NVIDIA, AMD ve Intel** kartların tamamında tek kod yoluyla sıfır-kopya çalışır; CBR / VBR / Quality (QP), bitrate, FPS, keyframe aralığı, B-frame ve profil ayarlarını sunar.
   - Hem V1'in 3-GPU güvencesi hem de herhangi bir native sürücü hatasında otomatik yedek katmanıdır.
2. **V1 — Native NVIDIA NVENC (`nvEncodeAPI64.dll`):**
   - Dinamik DLL yükleme (`libloading`), doğrudan `NV_ENC_DEVICE_TYPE_DIRECTX` (D3D11 — CUDA context açmadan, sürücü kilitlenmesi olmadan).
   - RTX 5060 (Blackwell) dahil Turing+ kartlarda tam OBS ayar şeması: **H.264, HEVC, AV1**; Rate Control (CBR, VBR, CQP); Preset **P1–P7**; Tuning (High Quality / Low Latency / Ultra Low Latency); Multipass (Disabled / Quarter / Full); **Lookahead**; **Spatial/Temporal AQ (Psycho-Visual Tuning)**; B-Frames; Keyframe Interval.
3. **V1.1 Zorunlu Yol Haritası — Native AMD AMF & Native Intel oneVPL:**
   - V1'de `VideoEncoder` trait'i, yetenek tarayıcısı ve ayar şeması AMF (`amfrt64.dll`: Pre-Analysis, VBAQ, Quality Preset, H.264/HEVC/AV1) ve Intel oneVPL (`libvpl`: ICQ/LA_ICQ, TU1–TU7, H.264/HEVC/AV1) için hazır tanımlanır; gerçek AMD ve Intel GPU'lar üzerinde doğrulama yapılarak **V1.1**'de aktif hale getirilir (V1'de AMD ve Intel kullanıcıları HMFT üzerinden kesintisiz çalışır).

### 5.5 Ses Mimarisi (`retrace-audio-win`)

- **Ortak Saat:** Tüm ses ve video paketleri aynı monotonik QPC zaman eksenine oturtulur; saat kayması (clock drift) yumuşak yeniden örnekleme ile telafi edilir.
- **Varsayılan Mod (Tek Kanal):** Sistem Varsayılan Çıkışı (WASAPI Loopback) + Varsayılan Mikrofon (WASAPI Capture) lock-free float32 mikserde birleşir → Tek AAC-LC 48 kHz stereo (192 kbps) kanalı.
- **Gelişmiş Mod (OBS Multi-Track — Ayarlardan Açılır):**
  - En fazla **6 bağımsız ses kanalı (Track 1–6)** ve OBS tarzı kaynak → kanal yönlendirme matrisi `[bool; 6]`.
  - Kaynak türleri:
    - Sistem Çıkışı (WASAPI Loopback — isteğe bağlı **en fazla 1 uygulama ağacını hariç tutma**, ör. Spotify'ı masaüstü sesinden çıkarma, Windows'un native `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` API'siyle sıfır yarış/ses kopmasıyla).
    - Mikrofon (kazanç, susturma, basit gürültü kapısı).
    - **Uygulama Bazlı Ses Kaynakları (OBS modeli):** İstediğin kadar uygulamayı ayrı kaynak olarak dahil etme (`PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` — ör. Oyun ayrı kaynak, Discord ayrı kaynak, her biri ayrı kanala veya ortak kanala yönlendirilebilir).
  - Varsayılan ses aygıtı değiştiğinde (kulaklık tak/çıkar) `IMMNotificationClient` ile akış otomatik yeni aygıta geçer.

### 5.6 GOP-Hizalı RAM Ring Buffer & Çökme Korumalı Kayıt (`retrace-buffer` + `retrace-media`)

- **Veri Yapısı:** Sıkıştırılmış video paketleri (`Arc<[u8]>`, `pts_us`, `dts_us`, `is_keyframe`) ve kanal bazlı sıkıştırılmış ses paketleri sınırlı `VecDeque` yapısında saklanır. Codec başlıkları (SPS/PPS/VPS veya AV1 sequence header) önbelleklenir.
- **Çift Limit:** Hedef süre (15s – 600s) + maksimum RAM tavanı (varsayılan 1024 MB, özelleştirilebilir). Eski veriler yalnızca **tam GOP sınırından** (sonraki IDR keyframe'e kadar) silinir.
- **Anlık Kayıt (`Alt+F10`):**
  1. İstenen süreyi kapsayan en eski IDR keyframe'den itibaren `Arc::clone` ile **<1 ms** snapshot alınır (yakalama thread'i hiç bloklanmaz).
  2. Arka plan yazım thread'i, LGPL `libavformat` ile geçici dosyaya (`*.mp4.tmp`) **Fragmented MP4** (`frag_keyframe+empty_moov+default_base_moof` — çökme korumalı) veya ayardan seçildiyse **MKV** yazar, ardından atomik olarak hedef adına (`YYYY-MM-DD_HH-MM-SS_<AktifUygulama>.mp4`) taşır.
  3. Yazım tamamlanınca köşe bildirimi + onay sesi tetiklenir ve galeri indeksi güncellenir.

### 5.7 Kısayol, Bildirim ve GPUI Arayüz Taslağı

- **Kısayollar:** Varsayılan `Alt+F10` (Klip Kaydet), ayrıca Tampon Aç/Kapat ve Mikrofon Sustur kısayolları. `RegisterHotKey` çakışma kontrolü (ör. NVIDIA/AMD uygulaması aynı kısayolu tutuyorsa kullanıcıyı uyarır) + `WM_INPUT` yedeği.
- **Bildirim Hapı:** Tıklamaları geçiren, odağı çalmayan (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOPMOST`) hafif köşe bildirimi (konum seçilebilir) + isteğe bağlı kısa onay sesi (`✓ Retrace • Son 60 sn kaydedildi • 38.4 MB`).
- **Klip Galerisi + Dahili Video Oynatıcı + Anlık Kayıpsız Kırpıcı:**
  - **Oynatıcı:** LGPL `libavcodec` + **D3D11VA** donanım decode (Microsoft Store HEVC/AV1 eklentisi gerekmez) + WASAPI çok kanallı canlı ses miksajı (oynatıcıda her ses kanalı tek tıkla aç/kapat).
  - **Kayıpsız Kırpıcı (V1):** Başlangıç ve bitiş noktaları en yakın keyframe'e hizalanır (GOP ~1–2 sn hassasiyet) ve **saniyenin altında** sıfır kalite kaybıyla yeni klip olarak kaydedilir. Çok kanallı kliplerde kullanıcı dışa aktarırken iki seçenekten birini seçer:
    1. **Seçili ses kanallarını ayrı koru** (video + seçili ses paketleri doğrudan stream-copy),
    2. **Discord/Paylaşım için tek stereo kanala birleştir (Downmix)** (video kayıpsız stream-copy, yalnızca seçili ses kanalları decode → mix → tek AAC stereo olarak yazılır).

```text
+----------------------------------------------------------------------------------+
| [R] Retrace          [ Kontrol ]   [ Klipler ]   [ Ayarlar ]        [_] [□] [X]  |
+----------------------------------------------------------------------------------+
|                                                                                  |
|  ● REPLAY TAMPONU AKTİF                      [ ŞİMDİ KAYDET (Alt+F10) ]  [DURDUR]|
|  GPU: RTX 5060 Laptop (NVENC AV1) • 1080p 60 FPS • Tampon: 60/60 sn (134 MB RAM) |
|  Kayıp Kare: 0  •  Monitör 1 (HDR→SDR Aktif)  •  Ses: Tek Kanal                  |
|                                                                                  |
|  Hızlı Ayarlar:                                                                  |
|  Süre: [ 30 sn ] [● 60 sn ] [ 2 dk ] [ 5 dk ]   Kısayol: [ Alt + F10 ]           |
|                                                                                  |
|  Son Klipler                                                     [Tümünü Gör →]  |
|  +---------------+  +---------------+  +---------------+  +---------------+      |
|  | [Thumbnail]   |  | [Thumbnail]   |  | [Thumbnail]   |  | [Thumbnail]   |      |
|  | Valorant      |  | CS2           |  | Masaüstü      |  | Elden Ring    |      |
|  | 01:00 • 42MB  |  | 01:00 • 39MB  |  | 00:45 • 18MB  |  | 01:00 • 51MB  |      |
|  +---------------+  +---------------+  +---------------+  +---------------+      |
+----------------------------------------------------------------------------------+
```

```text
+----------------------------------------------------------------------------------+
| [R] Retrace          [ Kontrol ]   [*Klipler*]   [ Ayarlar ]        [_] [□] [X]  |
+----------------------+-----------------------------------------------------------+
| Arama: [__________]  | +-------------------------------------------------------+ |
| Filtre: [Tümü    ▾]  | |              [ D3D11VA Video Viewport ]               | |
|                      | +-------------------------------------------------------+ |
| > [■] Valorant 22:14 | [▶] 00:18 / 01:00   [====[===|========]====]   🔊 [═══]  |
|       01:00 • 42 MB  | Kırpma: Baş [00:12.0]  Son [00:48.5]  (~36.5 sn, GOP)    |
|   [ ] CS2      21:50 | Ses Kanalları: [✓ T1: Oyun]  [✓ T2: Mikrofon]             |
|       01:00 • 39 MB  | Ses Çıktısı: (●) Tek Kanal Birleştir  ( ) Ayrı Koru       |
|   [ ] Masaüstü 21:05 |                                                           |
|       00:45 • 18 MB  | [✂ Kayıpsız Kırp (Anında)]  [Kopyala] [Klasör] [Sil]     |
+----------------------+-----------------------------------------------------------+
```

```text
+----------------------------------------------------------------------------------+
| [R] Retrace          [ Kontrol ]   [ Klipler ]   [*Ayarlar*]        [_] [□] [X]  |
+------------------+---------------------------------------------------------------+
|  Genel           |  KODLAYICI (ENCODER)                Mod: [ Basit | ●Gelişmiş ]|
|  Video           |  -----------------------------------------------------------  |
| >Kodlayıcı       |  GPU Adaptörü:     [ Otomatik (RTX 5060 Laptop)         ▾ ]   |
|  Ses             |  Encoder Backend:  [ NVENC (Native)                     ▾ ]   |
|  Tekrar Tamponu  |  Video Codec:      [ AV1 / HEVC / H.264                 ▾ ]   |
|  Kısayollar      |  Oran Kontrolü:    [ CQP (Sabit Kalite)                 ▾ ]   |
|  Bildirimler     |  CQP Değeri:       [ 20 ]  (14 = En Yüksek, 28 = Küçük)       |
|  Gelişmiş        |  Keyframe Aralığı: [ 2 sn ]  •  B-Frames: [ 2 ]               |
|                  |  Preset:           [ P5 (Yavaş / Yüksek Kalite)         ▾ ]   |
|                  |  Multipass:        [ Çeyrek Çözünürlük                  ▾ ]   |
|                  |  [✓] Lookahead     [✓] Psycho-Visual Tuning (AQ)              |
+------------------+---------------------------------------------------------------+
```

### 5.8 Windows Setup Kurulumu (`installer/`)

- **Kurulum Aracı:** Inno Setup (kullanıcı düzeyinde, UAC istemeyen temiz Discord/Medal tarzı kurulum).
- **Dosya Düzeni:**
  - Program: `%LocalAppData%\Programs\Retrace\` (`retrace-engine.exe`, `retrace-ui.exe`, LGPL `avcodec/avformat/avutil/swscale/swresample` DLL'leri, `LICENSES/`).
  - Ayarlar & İndeks: `%AppData%\Retrace\` (`config.toml`, `gallery.db`, `logs/`).
  - Varsayılan Klipler: `%UserProfile%\Videos\Retrace\`.
- **Kurulum Seçenekleri:** Başlat Menüsü kısayolu, isteğe bağlı Masaüstü kısayolu, "Windows açıldığında arka planda başlat" (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), temiz kaldırıcı (Uninstall — klipleri varsayılan olarak korur).

---

## 6. Kararların Dağılımı

### Kullanıcı Tarafından Belirlenenler
- **Proje Adı:** Retrace.
- **Platform:** Windows 10/11 öncelikli (ileride Linux desteğine açık modüler çekirdek).
- **Yaklaşım & Arayüz:** Yaklaşım 2 (Saf Rust D3D11 + 2 Katmanlı Encoder + LGPL FFmpeg mux/oynatıcı/kırpıcı) + GPUI (Discord Phoenix tarzı) + Inno Setup kurulumu.
- **HDR:** V1'de otomatik HDR→SDR GPU ton eşleme (gerçek 10-bit HDR V2'ye).
- **GPU Teslim Sırası:** V1'de evrensel HMFT (NVIDIA + AMD + Intel'in tamamı çalışır) + Native NVIDIA NVENC (RTX 5060 Laptop üzerinde canlı test); **V1.1 zorunlu yol haritasında** Native AMD AMF ve Native Intel oneVPL.
- **Ses:** Varsayılan tek kanal, Ayarlar'dan OBS tarzı multi-track + uygulama bazlı ses seçimi.
- **Kırpıcı & Oynatıcı (V1):** Dahili D3D11VA oynatıcı + anlık kayıpsız GOP kırpma + seçili ses kanallarını ayrı koruma veya tek stereo kanala birleştirme (downmix).
- **Yakalama Hedefi:** Seçili tek monitör.

### Bizim Aldığımız Mühendislik Kararları *(İncelemenizde İstediğiniz Gibi Değiştirebilirsiniz)*
1. **İki süreçli izolasyon (`retrace-engine.exe` + talep üzerine `retrace-ui.exe`):** Oyun sırasında %0 UI GPU tüketimi ve UI hatalarından izole OBS kararlılığı.
2. **Standart kullanıcı (Medium-integrity / Non-Admin) çalışma modeli:** Per-user kurulumla (UAC yok, Explorer sürükle-bırak çalışır) tam uyumlu; global kısayol `RegisterHotKey` (çakışma uyarılı) + `WM_INPUT` kullanır. Yönetici olarak açılan oyunlar için opsiyonel Task Scheduler yükseltme modu V1.1'e bırakıldı.
3. **OBS tarzı WASAPI Process Loopback kuralı + Win10 sürüm kapısı:** İstediğin kadar uygulamayı ayrı kaynak olarak dahil etme + Masaüstü sesinden en fazla 1 uygulama ağacını (ör. Spotify) native hariç tutma (birden fazla ilişkisiz uygulamayı sanal sürücüsüz hariç tutmaya çalışırken oluşan ses kopma/yarış sorunlarından kaçınmak için). Process Loopback yalnızca Win10 Build 20348+ (21H2+/Win11) üzerinde açılır.
4. **Optimus / Hybrid-GPU adaptör eşleştirme:** RTX 5060 Laptop'ta dahili panel iGPU'ya bağlıyken NVENC'in çökmemesi için yakalama ve kodlama adaptörleri ayrı yönetilir (aynı adaptörde %100 sıfır-kopya, farklı adaptörde güvenli cross-adapter aktarımı).
5. **Çökme korumalı Fragmented MP4 varsayılanı:** Kayıt anında çökme olsa bile klip açılabilir kalır (Ayarlar'dan `.mkv` seçilebilir).
6. **Anti-cheat güvenli yakalama & bildirim:** Sıfır DLL enjeksiyonu, odağı çalmayan tıklama geçiren şeffaf köşe bildirimi + hafif onay sesi.

### Uygulama Planlayıcısına Bırakılan Detaylar
- Kesin crate sürümleri ve FFI bağlama detayları (`windows` feature seti, `gpui`/`gpui-kit` sürüm sabitlemesi, `libav*` ince FFI katmanı).
- Named Pipe IPC serileştirme biçimi (uzunluk önekli JSON vs binary çerçeveleme) ve galeri önbellek motoru (SQLite vs dosya indeksi).
- D3D11VA çözülen oynatıcı karelerinin GPUI viewport'una aktarımı (hedef pürüzsüz 60 FPS).
- Tema renk paleti, simge seti ve Türkçe/İngilizce yerelleştirme dosyası yapısı.
