from ecoflow.storage.config import Config


def test_legacy_config_migrates_before_defaults(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text(
        '[monitor]\nbattery_wh = 600\n'
        '[quiet_hours]\ntime_range = "23:00-07:00"\nmin_soc = 20\n',
        encoding="utf-8",
    )

    cfg = Config.load(path)
    assert cfg.get("monitor.capacity_wh") == 600
    assert cfg.get("monitor.quiet_hours") == "23:00-07:00"
    assert cfg.get("monitor.quiet_hours_min_soc") == 20


def test_explicit_new_config_takes_precedence(tmp_path):
    path = tmp_path / "config.toml"
    path.write_text(
        '[monitor]\nbattery_wh = 600\ncapacity_wh = 245\n'
        'quiet_hours = ""\nquiet_hours_min_soc = 10\n'
        '[quiet_hours]\ntime_range = "23:00-07:00"\nmin_soc = 20\n',
        encoding="utf-8",
    )

    cfg = Config.load(path)
    assert cfg.get("monitor.capacity_wh") == 245
    assert cfg.get("monitor.quiet_hours") == ""
    assert cfg.get("monitor.quiet_hours_min_soc") == 10
