# English. Every id here must also exist in id/main.ftl.

app-name = Dentalicord
save = Save
saved = Saved.
yes = Yes
no = No

## Navigation
nav-home = Home
nav-users = Users
nav-account = My account
nav-logout = Log out

## Errors
error-forbidden = You do not have access to this page.
error-not-found = Page not found.
error-internal = Something went wrong. Please try again.
error-back = Back to home

## Login
login-title = Log in
login-username = Username
login-password = Password
login-submit = Log in
login-invalid = Wrong username or password.
login-locked = Too many failed attempts. The account is locked for 15 minutes.
login-2fa-title = Two-step verification
login-2fa-help = Enter the 6-digit code from the authenticator app on your phone.
login-2fa-code = Code
login-2fa-submit = Verify
login-2fa-invalid = Wrong or already used code.
login-2fa-recovery-hint = Lost your phone? Enter one of your recovery codes in the same field.

## Home
home-welcome = Welcome, { $name }
home-intro = Choose a menu at the top to start working.

## Account
account-title = My account
account-role = Role
account-language = Language
locale-id = Bahasa Indonesia
locale-en = English
account-password = Password
password-change-link = Change password
account-2fa = Two-step verification
account-2fa-on = On.
account-2fa-off = Off.
account-2fa-enable = Turn on two-step verification
account-2fa-disable = Turn off
account-2fa-required = Required for Admin; cannot be turned off.

role-admin = Admin
role-assistant = Assistant

## Password
password-title = Change password
password-forced = An Admin set your password. Choose a new one to continue.
password-current = Current password
password-new = New password
password-confirm = Repeat new password
password-rule = At least 12 characters. A short sentence you can remember works best.
password-mismatch = The two new passwords do not match.
password-same = The new password must differ from the current one.
password-wrong-current = The current password is wrong.
password-too-short = The password must be at least 12 characters.
password-too-long = The password can be at most 256 characters.
password-too-common = This password is too common. Choose another one.

## Two-factor setup
totp-title = Turn on two-step verification
totp-forced = Admins must use two-step verification. Finish this step to continue.
totp-step-app = Install an authenticator app on your phone (for example Google Authenticator, Microsoft Authenticator or Aegis).
totp-step-scan = Scan the QR code below with that app.
totp-step-code = Enter the 6-digit code the app shows.
totp-qr-alt = QR code for the authenticator app
totp-manual = Cannot scan? Type this key into the app:
totp-confirm = Turn on
totp-invalid = Wrong code. Check the phone's clock and try again.
recovery-title = Recovery codes
recovery-help = Keep these codes somewhere safe (for example printed and in a locked drawer). Each code logs you in once if you lose your phone. They will not be shown again.
recovery-done = I have saved them

## Users
users-title = Users
users-new = New user
users-status = Status
users-actions = Actions
users-active = Active
users-inactive = Inactive
users-deactivate = Deactivate
users-reactivate = Reactivate
users-reset-password = Reset password
user-display-name = Full name
user-username-rule = 3–32 characters: lowercase letters, digits, dot, underscore or hyphen.
user-temp-password = Temporary password
user-temp-password-help = At least 12 characters. The user must change it at their first login.
user-reset-for = New password for { $name }. All of this user's sessions will end.
user-error-username = The username is not valid.
user-error-display-name = The full name is required (at most 100 characters).
user-error-taken = This username is already taken.

## Navigation (M2)
nav-queue = Queue
nav-patients = Patients
nav-corrections = Corrections
nav-settings = Settings
choose = — choose —

## Field errors
err-summary = Please check the marked fields.
err-required = Required.
err-too-long = Too long.
err-nik-format = The NIK must be 16 digits.
err-nik-or-parent = Enter the patient's NIK or, for a child without one, a parent's NIK.
err-bpjs-format = The BPJS number must be 13 digits.
err-phone-format = The mobile number must start with 08 (or +62) and have 10–13 digits.
err-dob-format = The date of birth is not valid.
err-dob-future = The date of birth cannot be in the future.
err-age = The age must be a number from 0 to 130.
err-rt-rw = RT/RW are numbers only (at most 3 digits).
err-postal-code = The postal code must be 5 digits.
err-consent = Confirm that the privacy notice was given and consent obtained.
err-self-approve = This correction is later than 2×24 hours: tick the approval as facility head.
err-email = The email address is not valid.
err-number = Enter a number.
err-patient-no-lower = The next number cannot be lowered.
err-patient-no-used = This number or a lower one is already in use.

## Patient fields
pronoun-tn = Mr
pronoun-ny = Mrs
pronoun-sdr = Young man
pronoun-nn = Miss
pronoun-an = Child
pronoun-by = Baby
sex-l = Male
sex-p = Female
insurance-bpjs = BPJS
insurance-umum = General (self-pay)
parent-mother = Mother
parent-father = Father
age-years = { $n } y
age-months = { $n } mo
pt-no = MR no.
pt-field = Field
pt-pronoun = Title
pt-full-name = Full name
pt-full-name-help = Without the title (Tn., Ny., …).
pt-sex = Sex
pt-insurance = Insurance status
pt-dob = Date of birth
pt-age-years = Or age (years)
pt-age-help = If the date of birth is unknown: it is estimated from the age.
pt-dob-estimated = Estimated date of birth
pt-occupation = Occupation
pt-nik = NIK
pt-nik-help = 16 digits, as on the KTP or family card.
pt-parent-nik = Parent's NIK
pt-parent-nik-help = Only for a child without a NIK yet (prefer the mother's).
pt-parent-rel = Parent
pt-bpjs-no = BPJS number
pt-bpjs-help = 13 digits; leave empty if none.
pt-bpjs-faskes = Patient's BPJS facility
pt-bpjs-faskes-help = Fill in if the patient's BPJS facility is outside the practice's area.
pt-address = Address
pt-addr-street = Street and house number
pt-addr-rt = RT
pt-addr-rw = RW
pt-addr-province = Province
pt-addr-regency = Regency/city
pt-addr-district = District
pt-addr-village = Village
pt-addr-postal = Postal code
pt-phone = Mobile number
pt-phone-help = Example: 0812 3456 7890
pt-hof-name = Head of family
pt-hof-occupation = Head of family's occupation
pt-emergency = Emergency contact
pt-em-name = Emergency contact name
pt-em-help = For a child: the guardian or parent.
pt-em-rel = Relationship
pt-em-phone = Emergency contact mobile
pt-empty = not filled in
pt-section-identity = Identity
pt-section-ids = NIK and BPJS
pt-section-address = Home address
pt-section-family = Family and contacts
pt-section-privacy = Privacy notice
pt-section-change = Kind of change
pt-privacy-consent = The privacy notice was given and the patient (or guardian) agreed to the processing of their data.
pt-privacy-consent-short = Privacy consent
pt-consent-given = Given { $detail }
pt-consent-missing = Not recorded
pt-needs-completion = Needs completion
pt-needs-completion-help = This patient's data is incomplete (imported from Excel). Complete it with Edit identity.
pt-archived = Archived
pt-archived-reason = This patient is archived. Reason: { $reason }
pt-merged-into = This patient is a duplicate and was merged into
pt-pending-correction = An identity correction is waiting for Admin approval.

## Patient pages
pt-search-title = Find a patient
pt-search-label = MR no., name, date of birth, NIK, BPJS number or mobile number
pt-search-button = Search
pt-search-help = NIK, BPJS and mobile numbers are matched on the full number. Date of birth: 17/05/1990, 05/1990 or 1990.
pt-search-archived = Show archived patients
pt-search-empty = No patients yet.
pt-search-none = Nothing found. Check the spelling, or register a new patient.
pt-search-recent = Latest registrations
pt-new-title = Register a patient
pt-edit-title = Edit identity
pt-change-update-help = Update: the facts changed (for example a new address or phone number, or a child got a NIK).
pt-change-correction-help = Correction: the earlier data was entered wrongly. A reason is required.
pt-late-admin = This data was saved more than 2×24 hours ago. A correction now needs your approval as facility head.
pt-late-assistant = This data was saved more than 2×24 hours ago. A correction will wait for Admin approval.
pt-reason = Reason
pt-self-approve = I approve this correction as facility head.
pt-edit-stale = Someone else changed this identity just now. Reload the page and make the change again.
pt-edit-pending-exists = A correction is still waiting for approval. Admin must decide it first.
pt-msg-created = Patient registered.
pt-msg-saved = Changes saved.
pt-msg-pending = Correction saved; it is waiting for Admin approval.
pt-msg-unchanged = Nothing changed.
pt-msg-archived = Patient archived.
pt-msg-restored = Patient restored.
pt-msg-merged = Duplicate merged.
pt-msg-merge-conflict = Both patients are in the same day's queue. Cancel one of them first.
pt-msg-merge-target = The MR number to keep was not found, is archived, or is this patient.
pt-msg-reason-required = A reason is required.
pt-msg-allergy-saved = Allergy information saved.
pt-msg-allergy-invalid = The allergen is required (and texts must not be too long).
pt-msg-allergy-active = There are active allergies; end them before changing the status.
pt-versions-title = Identity history
pt-version-no = Version
pt-change-kind = Kind
pt-changed-at = Time
pt-changed-by = By
pt-approved-by = Approved by
pt-late-correction = correction > 2×24 h
change-create = Registration
change-update = Update
change-correction = Correction
pt-admin-title = Archive and duplicates
pt-archive = Archive
pt-archive-help = The patient is hidden from search, not deleted, and can be restored.
pt-restore = Restore
pt-merge = Merge duplicate
pt-merge-help = { $no } will be archived as a duplicate; its queue entries move to the patient kept. Number { $no } is never reused.
pt-merge-keep = MR no. to keep

## Duplicate check
dup-title = This patient may already be registered
dup-help = Open the records below to check. If it is the same person, do not register them again.
dup-confirm = I checked: this is a different person, register anyway.
dup-nik = Same NIK
dup-bpjs = Same BPJS number
dup-name-dob = Same name and date of birth

## Allergies
allergy-title = Allergies
allergy-alert = ALLERGY
allergy-none-known = No known allergies
allergy-unknown = Allergies: the patient does not know
allergy-not-asked = Allergies not asked yet
allergy-allergen = Allergen
allergy-reaction = Reaction
allergy-notes = Notes
allergy-since = Recorded
allergy-add = Add allergy
allergy-end = End
allergy-end-reason = Reason for ending
allergy-set-none-known = Record: no known allergies
allergy-set-unknown = Record: the patient does not know

## Late corrections
corr-title = Corrections waiting for approval
corr-help = Identity corrections made more than 2×24 hours after the data was saved need Admin approval as facility head.
corr-none = No corrections are waiting.
corr-fields = Changed fields
corr-requested = Requested
corr-requested-by = Requested by { $who }
corr-review = Review
corr-field = Field
corr-current = Current
corr-proposed = Proposed
corr-approve-help = Approving records your approval as facility head.
corr-approve = Approve
corr-reject = Reject
corr-msg-approved = Correction approved and saved as a new version.
corr-msg-rejected = Correction rejected.
corr-msg-stale = The identity changed after this correction was requested; it can only be rejected.

## Queue
queue-title = Today's queue
queue-add-title = Add to today's queue
queue-add-patient = Find a patient to queue
queue-add = Add to queue
queue-channel = Channel
channel-online = Online (via WhatsApp)
channel-offline = Walk-in
channel-self-registration = Self-registration
queue-visit-insurance = Visit insurance status
queue-no = No.
queue-status = Status
queue-empty = No one is queued today yet.
queue-status-waiting = Waiting
queue-status-called = Called
queue-status-in-treatment = In treatment
queue-status-done = Done
queue-status-skipped = Skipped
queue-status-cancelled = Cancelled
queue-call = Call
queue-skip = Skip
queue-start = Start treatment
queue-finish = Done
queue-cancel = Cancel
queue-msg-added = Patient added to the queue.
queue-msg-already = This patient is already in today's queue.
queue-msg-wrong-status = The queue entry changed meanwhile; the list was reloaded.

## Settings
settings-title = Practice settings
settings-dentist = Dentist
settings-dentist-name = Dentist's name
settings-sip = SIP number (practice licence)
settings-str = STR number (registration)
settings-bpjs-code = BPJS facility code
settings-practice = Practice (PRAKTEK block)
settings-practice-name = Practice name
settings-address = Address
settings-city = City
settings-mobile = Mobile number
settings-email = Email
settings-office = Office (KANTOR block)
settings-office-help = The puskesmas where the dentist works, printed on the letterhead.
settings-show-office = Print the KANTOR block on the letterhead
settings-office-name = Office name
settings-office-phone = Office phone
settings-numbering = Patient numbers
settings-next-no = Next MR number
settings-next-no-help = Can only be raised. Highest number in use: { $highest }.
settings-saved = Settings saved.
settings-unchanged = Nothing changed.
ref-title = Reference data
ref-dataset = Dataset
ref-version = Version
ref-rows = Rows
ref-loaded = Loaded
ref-not-loaded = Not loaded
ref-help = Reference data is loaded on the server with the ops load-ref command.
ref-icd10 = ICD-10 (diagnoses)
ref-icd9cm = ICD-9-CM (procedures)
ref-regions = Kemendagri regions
ref-odontogram = Odontogram codes
ref-unknown = Other

## Privacy notice (draft, to be approved by the dentist: OQ-16)
privacy-show = Read the privacy notice
privacy-title = Privacy notice
privacy-intro = This practice keeps your personal data and medical record electronically.
privacy-purpose-title = What for
privacy-purpose = To provide dental care, keep the medical record, bill you, claim from BPJS if you are a member, and make the reports the government requires.
privacy-basis-title = Legal basis
privacy-basis = The duty to keep medical records (Permenkes No. 24 of 2022) and your consent, under Law No. 27 of 2022 on Personal Data Protection.
privacy-access-title = Who sees it
privacy-access = The dentist and practice staff, as their work requires. Data is shared only with BPJS Kesehatan and the Ministry of Health (SATUSEHAT) where required, or with others with your consent or by legal order.
privacy-retention-title = How long
privacy-retention = Medical records are kept for at least 25 years after the last visit, as the regulation requires. Data is stored encrypted and every access is logged.
privacy-rights-title = Your rights
privacy-rights = You may ask for a copy, have wrong data corrected, and ask for deletion. Deletion requests are decided one by one because of the duty to keep medical records.
privacy-contact-title = Contact
privacy-contact = Contact { $contact }.
privacy-contact-staff = Ask the practice staff.
privacy-version = Notice version: { $version }
