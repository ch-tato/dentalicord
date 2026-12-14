# Indonesian (default). Every id here must also exist in en/main.ftl.

app-name = Dentalicord
save = Simpan
saved = Tersimpan.
yes = Ya
no = Tidak

## Navigation
nav-home = Beranda
nav-users = Pengguna
nav-account = Akun saya
nav-logout = Keluar

## Errors
error-forbidden = Anda tidak memiliki akses ke halaman ini.
error-not-found = Halaman tidak ditemukan.
error-internal = Terjadi kesalahan. Silakan coba lagi.
error-back = Kembali ke beranda

## Login
login-title = Masuk
login-username = Nama pengguna
login-password = Kata sandi
login-submit = Masuk
login-invalid = Nama pengguna atau kata sandi salah.
login-locked = Terlalu banyak percobaan yang gagal. Akun dikunci selama 15 menit.
login-2fa-title = Verifikasi dua langkah
login-2fa-help = Masukkan kode 6 digit dari aplikasi autentikator di ponsel Anda.
login-2fa-code = Kode
login-2fa-submit = Verifikasi
login-2fa-invalid = Kode salah atau sudah dipakai.
login-2fa-recovery-hint = Ponsel hilang? Masukkan salah satu kode pemulihan Anda di kolom yang sama.

## Home
home-welcome = Selamat datang, { $name }
home-intro = Pilih menu di bagian atas untuk mulai bekerja.

## Account
account-title = Akun saya
account-role = Peran
account-language = Bahasa
locale-id = Bahasa Indonesia
locale-en = English
account-password = Kata sandi
password-change-link = Ganti kata sandi
account-2fa = Verifikasi dua langkah
account-2fa-on = Aktif.
account-2fa-off = Tidak aktif.
account-2fa-enable = Aktifkan verifikasi dua langkah
account-2fa-disable = Nonaktifkan
account-2fa-required = Wajib untuk Admin; tidak dapat dinonaktifkan.

role-admin = Admin
role-assistant = Asisten

## Password
password-title = Ganti kata sandi
password-forced = Kata sandi Anda dibuat oleh Admin. Pilih kata sandi baru sebelum melanjutkan.
password-current = Kata sandi saat ini
password-new = Kata sandi baru
password-confirm = Ulangi kata sandi baru
password-rule = Minimal 12 karakter. Kalimat pendek yang mudah diingat paling baik.
password-mismatch = Kedua kata sandi baru tidak sama.
password-same = Kata sandi baru harus berbeda dari yang sekarang.
password-wrong-current = Kata sandi saat ini salah.
password-too-short = Kata sandi minimal 12 karakter.
password-too-long = Kata sandi maksimal 256 karakter.
password-too-common = Kata sandi ini terlalu umum. Pilih yang lain.

## Two-factor setup
totp-title = Aktifkan verifikasi dua langkah
totp-forced = Admin wajib memakai verifikasi dua langkah. Selesaikan langkah ini sebelum melanjutkan.
totp-step-app = Pasang aplikasi autentikator di ponsel (misalnya Google Authenticator, Microsoft Authenticator, atau Aegis).
totp-step-scan = Pindai kode QR di bawah dengan aplikasi tersebut.
totp-step-code = Masukkan kode 6 digit yang muncul di aplikasi.
totp-qr-alt = Kode QR untuk aplikasi autentikator
totp-manual = Tidak bisa memindai? Ketik kunci ini di aplikasi:
totp-confirm = Aktifkan
totp-invalid = Kode salah. Periksa jam ponsel dan coba lagi.
recovery-title = Kode pemulihan
recovery-help = Simpan kode-kode ini di tempat aman (misalnya dicetak dan disimpan di lemari terkunci). Setiap kode hanya dapat dipakai sekali untuk masuk jika ponsel Anda hilang. Kode ini tidak akan ditampilkan lagi.
recovery-done = Sudah saya simpan

## Users
users-title = Pengguna
users-new = Pengguna baru
users-status = Status
users-actions = Tindakan
users-active = Aktif
users-inactive = Nonaktif
users-deactivate = Nonaktifkan
users-reactivate = Aktifkan kembali
users-reset-password = Atur ulang kata sandi
user-display-name = Nama lengkap
user-username-rule = 3–32 karakter: huruf kecil, angka, titik, garis bawah atau tanda hubung.
user-temp-password = Kata sandi sementara
user-temp-password-help = Minimal 12 karakter. Pengguna wajib menggantinya saat pertama kali masuk.
user-reset-for = Kata sandi baru untuk { $name }. Semua sesi pengguna ini akan diakhiri.
user-error-username = Nama pengguna tidak valid.
user-error-display-name = Nama lengkap wajib diisi (maksimal 100 karakter).
user-error-taken = Nama pengguna ini sudah dipakai.

## Navigation (M2)
nav-queue = Antrean
nav-patients = Pasien
nav-corrections = Koreksi
nav-settings = Pengaturan
choose = — pilih —

## Field errors
err-summary = Periksa kembali kolom yang ditandai.
err-required = Wajib diisi.
err-too-long = Terlalu panjang.
err-nik-format = NIK harus 16 angka.
err-nik-or-parent = Isi NIK pasien, atau untuk anak yang belum punya NIK, NIK orang tua.
err-bpjs-format = Nomor BPJS harus 13 angka.
err-phone-format = Nomor HP harus diawali 08 (atau +62) dan berisi 10–13 angka.
err-dob-format = Tanggal lahir tidak valid.
err-dob-future = Tanggal lahir tidak boleh di masa depan.
err-age = Usia harus angka 0–130.
err-rt-rw = RT/RW berisi angka saja (maksimal 3).
err-postal-code = Kode pos harus 5 angka.
err-consent = Konfirmasi bahwa pemberitahuan privasi sudah disampaikan dan persetujuan diperoleh.
err-self-approve = Koreksi ini lewat 2×24 jam: centang persetujuan sebagai kepala fasilitas.
err-email = Alamat email tidak valid.
err-number = Isi dengan angka.
err-patient-no-lower = Nomor berikutnya tidak boleh diturunkan.
err-patient-no-used = Nomor ini atau yang lebih kecil sudah dipakai.

## Patient fields
pronoun-tn = Tuan
pronoun-ny = Nyonya
pronoun-sdr = Saudara
pronoun-nn = Nona
pronoun-an = Anak
pronoun-by = Bayi
sex-l = Laki-laki
sex-p = Perempuan
insurance-bpjs = BPJS
insurance-umum = Umum
parent-mother = Ibu
parent-father = Ayah
age-years = { $n } Thn.
age-months = { $n } bln
pt-no = No. RM
pt-field = Kolom
pt-pronoun = Sebutan
pt-full-name = Nama lengkap
pt-full-name-help = Tanpa sebutan (Tn., Ny., …).
pt-sex = Jenis kelamin
pt-insurance = Status pasien
pt-dob = Tanggal lahir
pt-age-years = Atau usia (tahun)
pt-age-help = Jika tanggal lahir tidak diketahui: tanggal lahir diperkirakan dari usia.
pt-dob-estimated = Tanggal lahir perkiraan
pt-occupation = Pekerjaan
pt-nik = NIK
pt-nik-help = 16 angka sesuai KTP/KK.
pt-parent-nik = NIK orang tua
pt-parent-nik-help = Hanya untuk anak yang belum punya NIK (utamakan NIK ibu).
pt-parent-rel = Hubungan orang tua
pt-bpjs-no = Nomor BPJS
pt-bpjs-help = 13 angka; kosongkan jika tidak ada.
pt-bpjs-faskes = Faskes BPJS pasien
pt-bpjs-faskes-help = Isi jika faskes BPJS pasien di luar wilayah praktik.
pt-address = Alamat
pt-addr-street = Jalan dan nomor rumah
pt-addr-rt = RT
pt-addr-rw = RW
pt-addr-province = Provinsi
pt-addr-regency = Kabupaten/kota
pt-addr-district = Kecamatan
pt-addr-village = Kelurahan/desa
pt-addr-postal = Kode pos
pt-phone = Nomor HP
pt-phone-help = Contoh: 0812 3456 7890
pt-hof-name = Nama kepala keluarga
pt-hof-occupation = Pekerjaan kepala keluarga
pt-emergency = Kontak darurat
pt-em-name = Nama kontak darurat
pt-em-help = Untuk anak: wali/orang tua.
pt-em-rel = Hubungan
pt-em-phone = Nomor HP kontak darurat
pt-empty = belum diisi
pt-section-identity = Identitas
pt-section-ids = NIK dan BPJS
pt-section-address = Alamat domisili
pt-section-family = Keluarga dan kontak
pt-section-privacy = Pemberitahuan privasi
pt-section-change = Jenis perubahan
pt-privacy-consent = Pemberitahuan privasi sudah disampaikan dan pasien (atau walinya) menyetujui pengolahan data.
pt-privacy-consent-short = Persetujuan privasi
pt-consent-given = Diberikan { $detail }
pt-consent-missing = Belum tercatat
pt-needs-completion = Perlu dilengkapi
pt-needs-completion-help = Data pasien ini belum lengkap (impor dari Excel). Lengkapi lewat Ubah identitas.
pt-archived = Diarsipkan
pt-archived-reason = Pasien diarsipkan. Alasan: { $reason }
pt-merged-into = Pasien ini duplikat dan sudah digabung ke
pt-pending-correction = Ada koreksi identitas yang menunggu persetujuan Admin.

## Patient pages
pt-search-title = Cari pasien
pt-search-label = No. RM, nama, tanggal lahir, NIK, nomor BPJS atau nomor HP
pt-search-button = Cari
pt-search-help = NIK, nomor BPJS dan nomor HP dicari dengan nomor lengkap. Tanggal lahir: 17/05/1990, 05/1990 atau 1990.
pt-search-archived = Tampilkan yang diarsipkan
pt-search-empty = Belum ada pasien.
pt-search-none = Tidak ditemukan. Periksa ejaan, atau daftarkan pasien baru.
pt-search-recent = Pendaftaran terakhir
pt-new-title = Daftarkan pasien
pt-edit-title = Ubah identitas
pt-change-update-help = Pembaruan: data memang berubah (misalnya pindah alamat, nomor HP baru, anak mendapat NIK).
pt-change-correction-help = Koreksi: data sebelumnya salah input. Wajib dengan alasan.
pt-late-admin = Data ini disimpan lebih dari 2×24 jam yang lalu. Koreksi sekarang memerlukan persetujuan Anda sebagai kepala fasilitas.
pt-late-assistant = Data ini disimpan lebih dari 2×24 jam yang lalu. Koreksi akan menunggu persetujuan Admin.
pt-reason = Alasan
pt-self-approve = Saya menyetujui koreksi ini sebagai kepala fasilitas.
pt-edit-stale = Identitas ini baru saja diubah oleh orang lain. Muat ulang halaman lalu ulangi perubahan.
pt-edit-pending-exists = Masih ada koreksi yang menunggu persetujuan. Admin perlu memutuskannya dulu.
pt-msg-created = Pasien terdaftar.
pt-msg-saved = Perubahan tersimpan.
pt-msg-pending = Koreksi tersimpan dan menunggu persetujuan Admin.
pt-msg-unchanged = Tidak ada perubahan.
pt-msg-archived = Pasien diarsipkan.
pt-msg-restored = Pasien dipulihkan.
pt-msg-merged = Duplikat digabung.
pt-msg-merge-conflict = Kedua pasien ada di antrean hari yang sama. Batalkan salah satu dulu.
pt-msg-merge-target = Nomor RM tujuan tidak ditemukan, diarsipkan, atau sama dengan pasien ini.
pt-msg-reason-required = Alasan wajib diisi.
pt-msg-allergy-saved = Data alergi tersimpan.
pt-msg-allergy-invalid = Nama alergen wajib diisi (teks tidak boleh terlalu panjang).
pt-msg-allergy-active = Masih ada alergi aktif; akhiri dulu sebelum mengubah status.
pt-versions-title = Riwayat identitas
pt-version-no = Versi
pt-change-kind = Jenis
pt-changed-at = Waktu
pt-changed-by = Oleh
pt-approved-by = Disetujui oleh
pt-late-correction = koreksi > 2×24 jam
change-create = Pendaftaran
change-update = Pembaruan
change-correction = Koreksi
pt-admin-title = Arsip dan duplikat
pt-archive = Arsipkan
pt-archive-help = Pasien disembunyikan dari pencarian, tidak dihapus, dan bisa dipulihkan.
pt-restore = Pulihkan
pt-merge = Gabungkan duplikat
pt-merge-help = { $no } akan diarsipkan sebagai duplikat; antreannya pindah ke pasien yang dipertahankan. Nomor { $no } tidak dipakai lagi.
pt-merge-keep = No. RM yang dipertahankan

## Duplicate check
dup-title = Mungkin pasien ini sudah terdaftar
dup-help = Buka data di bawah untuk memeriksa. Jika memang orang yang sama, jangan daftarkan lagi.
dup-confirm = Saya sudah memeriksa: ini orang yang berbeda, tetap daftarkan.
dup-nik = NIK sama
dup-bpjs = Nomor BPJS sama
dup-name-dob = Nama dan tanggal lahir sama

## Allergies
allergy-title = Alergi
allergy-alert = ALERGI
allergy-none-known = Tidak ada alergi yang diketahui
allergy-unknown = Alergi: pasien tidak tahu
allergy-not-asked = Alergi belum ditanyakan
allergy-allergen = Alergen
allergy-reaction = Reaksi
allergy-notes = Catatan
allergy-since = Dicatat
allergy-add = Tambah alergi
allergy-end = Akhiri
allergy-end-reason = Alasan diakhiri
allergy-set-none-known = Catat: tidak ada alergi yang diketahui
allergy-set-unknown = Catat: pasien tidak tahu

## Late corrections
corr-title = Koreksi menunggu persetujuan
corr-help = Koreksi identitas yang diajukan lebih dari 2×24 jam setelah data disimpan memerlukan persetujuan Admin sebagai kepala fasilitas.
corr-none = Tidak ada koreksi yang menunggu.
corr-fields = Kolom diubah
corr-requested = Diajukan
corr-requested-by = Diajukan oleh { $who }
corr-review = Periksa
corr-field = Kolom
corr-current = Sekarang
corr-proposed = Usulan
corr-approve-help = Dengan menyetujui, Anda mencatat persetujuan sebagai kepala fasilitas.
corr-approve = Setujui
corr-reject = Tolak
corr-msg-approved = Koreksi disetujui dan disimpan sebagai versi baru.
corr-msg-rejected = Koreksi ditolak.
corr-msg-stale = Identitas sudah berubah sejak koreksi diajukan; koreksi ini hanya bisa ditolak.

## Queue
queue-title = Antrean hari ini
queue-add-title = Masukkan ke antrean hari ini
queue-add-patient = Cari pasien untuk antrean
queue-add = Masukkan antrean
queue-channel = Cara datang
channel-online = Online (via WhatsApp)
channel-offline = Datang langsung
channel-self-registration = Pendaftaran mandiri
queue-visit-insurance = Status kunjungan
queue-no = No.
queue-status = Status
queue-empty = Belum ada antrean hari ini.
queue-status-waiting = Menunggu
queue-status-called = Dipanggil
queue-status-in-treatment = Sedang ditangani
queue-status-done = Selesai
queue-status-skipped = Dilewati
queue-status-cancelled = Batal
queue-call = Panggil
queue-skip = Lewati
queue-start = Mulai perawatan
queue-finish = Selesai
queue-cancel = Batalkan
queue-msg-added = Pasien masuk antrean.
queue-msg-already = Pasien ini sudah ada di antrean hari ini.
queue-msg-wrong-status = Status antrean sudah berubah; daftar dimuat ulang.

## Settings
settings-title = Pengaturan praktik
settings-dentist = Dokter gigi
settings-dentist-name = Nama dokter gigi
settings-sip = Nomor SIP
settings-str = Nomor STR
settings-bpjs-code = Kode faskes BPJS
settings-practice = Praktik (blok PRAKTEK)
settings-practice-name = Nama praktik
settings-address = Alamat
settings-city = Kota
settings-mobile = Nomor HP
settings-email = Email
settings-office = Kantor (blok KANTOR)
settings-office-help = Puskesmas tempat dokter bertugas, dicetak di kop surat.
settings-show-office = Cetak blok KANTOR di kop surat
settings-office-name = Nama kantor
settings-office-phone = Telepon kantor
settings-numbering = Nomor pasien
settings-next-no = Nomor RM berikutnya
settings-next-no-help = Hanya bisa dinaikkan. Nomor tertinggi yang terpakai: { $highest }.
settings-saved = Pengaturan tersimpan.
settings-unchanged = Tidak ada perubahan.
ref-title = Data referensi
ref-dataset = Data
ref-version = Versi
ref-rows = Baris
ref-loaded = Dimuat
ref-not-loaded = Belum dimuat
ref-help = Data referensi dimuat di server dengan perintah ops load-ref.
ref-icd10 = ICD-10 (diagnosa)
ref-icd9cm = ICD-9-CM (tindakan)
ref-regions = Wilayah Kemendagri
ref-odontogram = Kode odontogram
ref-unknown = Lainnya

## Privacy notice (draft, to be approved by the dentist: OQ-16)
privacy-show = Baca pemberitahuan privasi
privacy-title = Pemberitahuan privasi
privacy-intro = Praktik ini menyimpan data pribadi dan rekam medis Anda secara elektronik.
privacy-purpose-title = Untuk apa
privacy-purpose = Untuk pelayanan dan perawatan gigi, rekam medis, penagihan, klaim BPJS bila Anda peserta BPJS, dan pelaporan yang diwajibkan pemerintah.
privacy-basis-title = Dasar hukum
privacy-basis = Kewajiban menyelenggarakan rekam medis (Permenkes No. 24 Tahun 2022) dan persetujuan Anda, sesuai UU No. 27 Tahun 2022 tentang Pelindungan Data Pribadi.
privacy-access-title = Siapa yang melihat
privacy-access = Dokter gigi dan staf praktik sesuai tugasnya. Data hanya dibagikan kepada BPJS Kesehatan dan Kementerian Kesehatan (SATUSEHAT) bila diwajibkan, atau kepada pihak lain dengan persetujuan Anda atau perintah hukum.
privacy-retention-title = Berapa lama
privacy-retention = Rekam medis disimpan paling sedikit 25 tahun sejak kunjungan terakhir, sesuai peraturan. Data disimpan terenkripsi dan setiap akses dicatat.
privacy-rights-title = Hak Anda
privacy-rights = Anda berhak meminta salinan, memperbaiki data yang salah, dan mengajukan penghapusan. Permintaan penghapusan dipertimbangkan satu per satu karena kewajiban penyimpanan rekam medis.
privacy-contact-title = Kontak
privacy-contact = Hubungi { $contact }.
privacy-contact-staff = Hubungi petugas praktik.
privacy-version = Versi pemberitahuan: { $version }
