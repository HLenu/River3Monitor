"""历史页：曲线 + 统计 + 导出。"""

from __future__ import annotations

import time

from PySide6.QtWidgets import QHBoxLayout, QWidget
from qfluentwidgets import BodyLabel, CaptionLabel, PrimaryPushButton, PushButton, SimpleCardWidget

from app import resources
from app.core import status as status_module
from app.pages.base import BasePage
from app.widgets.chart import HistoryChart
from app.widgets.common import Metric, MetricRow, PageHeader, make_button, make_label


class HistoryPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("historyPage", parent)
        self.ctx = ctx

        self.add(PageHeader("历史", "最近 24 小时的电池与负载变化（每 10 秒采样一次）"))

        self.outages = Metric("停电次数", "次")
        self.outage_minutes = Metric("停电总时长", "分钟")
        self.soc_min = Metric("最低电量", "%")
        self.avg_load = Metric("平均负载", "W")
        self.add(MetricRow([self.outages, self.outage_minutes, self.soc_min, self.avg_load]))

        self.summary = make_label(CaptionLabel, "", self, wrap=True)
        self.summary.setTextColor("#6b6b6b", "#9a9a9a")
        self.add(self.summary)

        card = SimpleCardWidget(self)
        from PySide6.QtWidgets import QVBoxLayout

        layout = QVBoxLayout(card)
        layout.setContentsMargins(16, 16, 16, 16)
        self.chart = HistoryChart(card)
        layout.addWidget(self.chart)
        self.add(card)

        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, 8, 0, 0)
        row.addWidget(make_button(PrimaryPushButton, "刷新", actions, self.refresh))
        row.addWidget(make_button(PushButton, "导出最近 7 天 CSV", actions, self.export))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()
        self.refresh()

    # ------------------------------------------------------------------
    def refresh(self) -> None:
        """同步读取（点「刷新」按钮时用；主窗口走后台线程 apply()）。"""
        self.apply(status_module.history_series(24), status_module.history_summary(24))

    def apply(self, points: list, stats: dict) -> None:
        stats = stats or {}
        self.chart.set_points(points)
        if not stats.get("rows"):
            self.summary.setText("还没有历史记录（监控运行后会自动写入 logs/history.csv）")
            return
        self.outages.set_value(f"{stats.get('outages', 0)}", "次")
        self.outage_minutes.set_value(f"{stats.get('outage_minutes', 0):.0f}", "分钟")
        soc_min = stats.get("soc_min")
        self.soc_min.set_value("—" if soc_min is None else f"{soc_min:.0f}", "%")
        self.avg_load.set_value(f"{stats.get('out_w_avg') or 0:.0f}", "W")
        self.summary.setText(
            f"采样 {stats['rows']} 条（{stats.get('first_time', '')} ~ {stats.get('last_time', '')}）"
            f"　峰值负载 {stats.get('out_w_max') or 0:.0f} W"
            + (f"　估算用电约 {stats['est_wh']:.0f} Wh" if stats.get("est_wh") else "")
        )

    def export(self) -> None:
        out = resources.logs_dir() / f"history_export_{time.strftime('%Y%m%d_%H%M%S')}.csv"
        self.ctx.run_task(["history", "--hours", "168", "--out", str(out)], announce=f"导出历史到 {out.name}")
