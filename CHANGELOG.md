# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.0](https://github.com/twasa/rust_audio_mixer/compare/v0.2.0...v0.3.0) (2027-01-01)


### Features

* **ui:** toggle app mute by clicking app icon instead of separate speaker button ([#5](https://github.com/twasa/rust_audio_mixer/issues/5)) ([5d0cbb3](https://github.com/twasa/rust_audio_mixer/commit/5d0cbb3ff01445da0894091b71942cf37b197ea6))


### Bug Fixes

* **tray:** enforce single instance mutex and wake existing flyout ([#3](https://github.com/twasa/rust_audio_mixer/issues/3)) ([052ec71](https://github.com/twasa/rust_audio_mixer/commit/052ec712891eee7091a2ccc02ef61364451dfab0))

## [0.2.0](https://github.com/twasa/rust_audio_mixer/compare/v0.1.0...v0.2.0) (2026-12-31)


### Features

* implement Windows native WASAPI audio mixer MVP ([#1](https://github.com/twasa/rust_audio_mixer/issues/1)) ([0166ee4](https://github.com/twasa/rust_audio_mixer/commit/0166ee4febbab938728e76fab4b2a9f273b46ce1))

## [Unreleased]

### Added
- Initial project scaffold, pure-Rust `domain` layer, and Windows CI/Release pipelines.
