// The pages that say what Retrace is and what it does with data. Google reads them before it lets
// everyone connect their Drive, so they have to stay true when the app changes.

const head = (title, text) =>
  `<title>${title}</title><meta name="description" content="${text}">
<meta property="og:site_name" content="Retrace"><meta property="og:title" content="${title}">
<meta property="og:description" content="${text}">`;

export const home = [
  {
    path: "/",
    head: head("Retrace - instant replay for Windows", "Saves the last moments of your game as a clip. Free and open source."),
    body: `<main><h1>Save what just happened in your game</h1>
<p>Retrace is a free, open source instant replay app for Windows. It keeps the last moments of your screen in memory, and one key press saves them as a clip. You can then trim the clip, join it with others, and share it.</p>
<a class="key main" href="https://github.com/crazydurhan/retrace/releases/latest">Download for Windows</a>
<p class="quiet">No account with us, no ads, no watermark. <a href="/tr" lang="tr">Türkçe</a></p>
<h2>Sharing clips with Google Drive</h2>
<p>Retrace can share a clip by link, if you want that. You connect your own Google Drive, and then:</p>
<ul><li>Retrace uploads only the clips you choose to share, into a folder named Retrace in your Drive.</li>
<li>It makes each of these clips viewable for anyone who has its link, and copies the link for you.</li>
<li>The link opens a player on this site. The video comes from your Google Drive.</li></ul>
<p>Retrace asks only for access to files that it created itself. It cannot see anything else in your Drive. Everything but sharing by link works without Google Drive. Read the <a href="/privacy">privacy policy</a>.</p></main>`,
  },
  {
    path: "/tr",
    head: head("Retrace - Windows için anlık tekrar", "Oyununun son anlarını klip olarak kaydeder. Ücretsiz ve açık kaynak."),
    body: `<main lang="tr"><h1>Oyunda az önce olanı kaydet</h1>
<p>Retrace, Windows için ücretsiz ve açık kaynak bir anlık tekrar uygulaması. Ekranının son anlarını bellekte tutar, tek tuşla klip olarak kaydeder. Sonra klibi kırpabilir, başkalarıyla birleştirebilir ve paylaşabilirsin.</p>
<a class="key main" href="https://github.com/crazydurhan/retrace/releases/latest">Windows için indir</a>
<p class="quiet">Bizde hesap açman gerekmez. Reklam ve filigran yok. <a href="/" lang="en">English</a></p>
<h2>Google Drive ile klip paylaşma</h2>
<p>İstersen Retrace klipleri linkle paylaşır. Kendi Google Drive'ını bağlarsın, sonra:</p>
<ul><li>Retrace yalnızca paylaşmayı seçtiğin klipleri Drive'ındaki Retrace klasörüne yükler.</li>
<li>Bu klipleri linke sahip olan herkesin izleyebileceği şekilde açar ve linki kopyalar.</li>
<li>Link bu sitedeki oynatıcıyı açar. Video senin Google Drive'ından gelir.</li></ul>
<p>Retrace yalnızca kendi oluşturduğu dosyalara erişim ister. Drive'ındaki başka hiçbir şeyi göremez. Linkle paylaşım dışındaki her şey Google Drive olmadan çalışır. <a href="/tr/privacy">Gizlilik politikasını</a> oku.</p></main>`,
  },
];

export const privacy = [
  {
    path: "/privacy",
    head: head("Privacy policy - Retrace", "What Retrace does with your data."),
    body: `<main><h1>Privacy policy</h1>
<p class="quiet">Retrace for Windows and this website. Last changed on January 1, 2027. <a href="/tr/privacy" lang="tr">Türkçe</a></p>
<p>Retrace has no accounts, no ads, and no tracking. Its developers do not receive your recordings, your clips, your settings, or anything from your Google account.</p>
<h2>On your computer</h2>
<p>Recordings, clips, settings, and logs stay on your computer. Clips leave it only when you share them.</p>
<h2>Google Drive</h2>
<p>Sharing by link is optional. It starts when you connect your Google Drive in the app.</p>
<ul><li><b>Access:</b> Retrace asks for the permission <code>drive.file</code>. With it, Retrace can only see and change files in your Drive that it created itself. It does not ask for your name, email address, or contacts.</li>
<li><b>Use:</b> Retrace uses this access only to make a folder named Retrace in your Drive, upload the clips you choose to share with their name and a small picture, and make each of them viewable for anyone with its link.</li>
<li><b>Storage:</b> The token that keeps the connection is stored only on your computer, encrypted by Windows for your user account. It is sent to nobody but Google.</li>
<li><b>Sharing:</b> Data from your Google account is not sold, not given to others, not used for ads, and not used to train artificial intelligence. No person reads it. A clip that you share can be watched by anyone who has its link.</li></ul>
<p>Retrace's use and transfer of information received from Google APIs adheres to the <a href="https://developers.google.com/terms/api-services-user-data-policy">Google API Services User Data Policy</a>, including the Limited Use requirements.</p>
<h2>Ending it and deleting clips</h2>
<ul><li>Disconnect Google Drive in the settings of Retrace under Clips, or at <a href="https://myaccount.google.com/connections">myaccount.google.com/connections</a>. Retrace then deletes the token from your computer. If you disconnect at Google, it does so at the next upload.</li>
<li>Clips that you shared stay in your Drive until you delete them there or stop sharing them. After that, their links no longer work.</li></ul>
<h2>This website</h2>
<p>When someone opens a link to a clip, this site asks Google for the name and size of that clip and shows a player. The video and its picture come from Google. The site sets no cookies, counts no visitors, and stores nothing about clips or viewers. If Google refuses to send the video directly, the page shows Google Drive's own player instead, and that player may set Google's cookies. Like every website, its host Cloudflare and Google receive the IP address of visitors to deliver the page and the video. Their own policies apply: <a href="https://www.cloudflare.com/privacypolicy/">Cloudflare</a>, <a href="https://policies.google.com/privacy">Google</a>.</p>
<h2>Updates</h2>
<p>Unless you turn it off, Retrace asks GitHub whether there is a new version. GitHub receives your IP address then.</p>
<h2>Questions</h2>
<p>Ask at <a href="https://github.com/crazydurhan/retrace/issues">github.com/crazydurhan/retrace/issues</a>. Changes to this policy appear on this page with their date.</p></main>`,
  },
  {
    path: "/tr/privacy",
    head: head("Gizlilik politikası - Retrace", "Retrace verilerinle ne yapar."),
    body: `<main lang="tr"><h1>Gizlilik politikası</h1>
<p class="quiet">Windows için Retrace ve bu web sitesi. Son değişiklik: 1 Ocak 2027. <a href="/privacy" lang="en">English</a></p>
<p>Retrace'te hesap, reklam ve takip yok. Geliştiricilere kayıtların, kliplerin, ayarların ya da Google hesabından herhangi bir şey gelmez.</p>
<h2>Bilgisayarında</h2>
<p>Kayıtlar, klipler, ayarlar ve günlükler bilgisayarında kalır. Klipler yalnızca sen paylaşınca dışarı çıkar.</p>
<h2>Google Drive</h2>
<p>Linkle paylaşım isteğe bağlıdır. Uygulamada Google Drive'ını bağlayınca başlar.</p>
<ul><li><b>Erişim:</b> Retrace <code>drive.file</code> iznini ister. Bununla Drive'ında yalnızca kendi oluşturduğu dosyaları görebilir ve değiştirebilir. Adını, e-posta adresini ya da kişilerini istemez.</li>
<li><b>Kullanım:</b> Retrace bu erişimi yalnızca Drive'ında Retrace adlı bir klasör açmak, paylaşmayı seçtiğin klipleri adları ve küçük bir resimle yüklemek ve her birini linke sahip olan herkesin izleyebileceği hâle getirmek için kullanır.</li>
<li><b>Saklama:</b> Bağlantıyı sürdüren anahtar yalnızca bilgisayarında durur, Windows onu kullanıcı hesabın için şifreler. Google dışında kimseye gönderilmez.</li>
<li><b>Paylaşma:</b> Google hesabından gelen veriler satılmaz, başkasına verilmez, reklam ya da yapay zekâ eğitimi için kullanılmaz. Hiç kimse okumaz. Paylaştığın klibi, linkine sahip olan herkes izleyebilir.</li></ul>
<p>Retrace, Google API'lerinden aldığı bilgileri <a href="https://developers.google.com/terms/api-services-user-data-policy">Google API Hizmetleri Kullanıcı Verileri Politikası</a>'na ve oradaki Sınırlı Kullanım şartlarına uygun olarak kullanır ve aktarır.</p>
<h2>Bağlantıyı kesme ve klipleri silme</h2>
<ul><li>Google Drive bağlantısını Retrace ayarlarında Klipler altından ya da <a href="https://myaccount.google.com/connections">myaccount.google.com/connections</a> adresinden kes. Retrace anahtarı bilgisayarından siler. Bağlantıyı Google'da kesersen bunu bir sonraki yüklemede yapar.</li>
<li>Paylaştığın klipler, sen silene ya da paylaşımı kapatana kadar Drive'ında kalır. Sonrasında linkleri çalışmaz.</li></ul>
<h2>Bu web sitesi</h2>
<p>Biri klip linkini açınca site Google'dan o klibin adını ve boyutunu sorar ve oynatıcıyı gösterir. Video ve resmi Google'dan gelir. Site çerez kullanmaz, ziyaretçi saymaz, klipler ve izleyenler hakkında bir şey saklamaz. Google videoyu doğrudan vermezse sayfa onun yerine Google Drive'ın kendi oynatıcısını gösterir ve bu oynatıcı Google çerezleri kullanabilir. Her web sitesinde olduğu gibi, sayfayı barındıran Cloudflare ve videoyu veren Google ziyaretçinin IP adresini alır. Onların kendi politikaları geçerlidir: <a href="https://www.cloudflare.com/privacypolicy/">Cloudflare</a>, <a href="https://policies.google.com/privacy">Google</a>.</p>
<h2>Güncellemeler</h2>
<p>Kapatmadıysan Retrace, yeni sürüm olup olmadığını GitHub'a sorar. GitHub o sırada IP adresini alır.</p>
<h2>Sorular</h2>
<p><a href="https://github.com/crazydurhan/retrace/issues">github.com/crazydurhan/retrace/issues</a> adresinden sor. Bu politikadaki değişiklikler tarihiyle birlikte bu sayfada görünür.</p></main>`,
  },
];
