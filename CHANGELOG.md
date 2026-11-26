# Changelog

All notable changes to this project are documented here.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

### Changed

- Renamed the project from `ai_mp3tag` to **TagForge** (`tagforge`): crate and exe name,
  window title, About dialog, installer (`tagforge-<version>-setup.exe`) and the
  "Open in tagforge" Explorer menu item. The installer's AppId is unchanged, so
  installing over 1.0.0 upgrades it in place.
- Settings are now stored in `%APPDATA%\tagforge`; settings from `%APPDATA%\ai_mp3tag`
  are not carried over.

## [1.0.0]

- First release.
