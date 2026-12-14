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
