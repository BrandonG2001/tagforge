# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [1.1.0] - 2026-11-26

### Added

- Colour themes under View > Theme: Dark (default), Light, Dark blue and Gray. The choice
  is saved with the other settings and overrides the operating system's dark/light mode.
- Dual license: MIT or Apache-2.0 (`LICENSE-MIT`, `LICENSE-APACHE`).

### Changed

- Renamed the project from `ai_mp3tag` to **TagForge** (`tagforge`): crate and exe name,
  window title, About dialog, installer (`tagforge-<version>-setup.exe`) and the
  "Open in tagforge" Explorer menu item. The installer's AppId is unchanged, so
  installing over 1.0.0 upgrades it in place.
- Settings are now stored in `%APPDATA%\tagforge`; settings from `%APPDATA%\ai_mp3tag`
  are not carried over.
- Errors are now typed (`thiserror`) in the library modules and carry context (`anyhow`)
  in the app. Messages are unchanged, except that Filename - Tag and Tag - Tag errors
  now name the file they belong to.
- `.env` is git-ignored, ready for API tokens.

## [1.0.0]

- First release.
