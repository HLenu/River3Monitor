"""历史分析页：多周期切换（6h/12h/24h/7d）、电量与负载走势曲线、停电汇总与数据导出。"""

from __future__ import annotations

import time

from PySide6.QtCore import Qt
from PySide6.QtWidgets import QHBoxLayout, QVBoxLayout, QWidget
from qfluentwidgets import CaptionLabel, PrimaryPushButton, PushButton, SegmentedWidget, SimpleCardWidget, StrongBodyLabel

from app.core import status as status_module
from app.design import SPACE_1, SPACE_2, SPACE_3
from app.pages.base import BasePage
from app.widgets.chart import HistoryChart
from app.widgets.common import Metric, MetricRow, PageHeader, make_button, make_label


class HistoryPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("historyPage", parent)
        self.ctx = ctx
        self.current_hours = 24

        self.add(PageHeader("供电历史与分析", "电池储能充放走势、负载功率曲线、停电连续性记录与报表导出"))

        # 时间范围选择器 (Fluent SegmentedWidget)
        time_bar = QWidget(self)
        tb_layout = QHBoxLayout(time_bar)
        tb_layout.setContentsMargins(0, SPACE_1, 0, SPACE_2)
        tb_layout.setSpacing(SPACE_2)

        self.range_pivot = SegmentedWidget(time_bar)
        self.range_pivot.addItem(routeKey="6", text="最近 6 小时", onClick=lambda: self._set_range(6))
        self.range_pivot.addItem(routeKey="12", text="最近 12 小时", onClick=lambda: self._set_range(12))
        self.range_pivot.addItem(routeKey="24", text="最近 24 小时", onClick=lambda: self._set_range(24))
        self.range_pivot.addItem(routeKey="168", text="最近 7 天", onClick=lambda: self._set_range(168))
        self.range_pivot.setCurrentItem("24")
        tb_layout.addWidget(self.range_pivot)
        tb_layout.addStretch(1)

        self.summary_badge = CaptionLabel("正在统计数据...", time_bar)
        self.summary_badge.setTextColor("#6b6b6b", "#9a9a9a")
        tb_layout.addWidget(self.summary_badge)
        self.add(time_bar)

        # 核心指标统计卡片网格
        self.outages = Metric("停电次数", "次")
        self.outage_minutes = Metric("停电时长", "分钟")
        self.soc_min = Metric("最低电量", "%")
        self.avg_load = Metric("平均负载", "W")
        self.peak_load = Metric("峰值输出", "W")
        self.est_wh = Metric("估算用电", "Wh")
        self.add(MetricRow([self.outages, self.outage_minutes, self.soc_min, self.avg_load, self.peak_load, self.est_wh]))

        # 图表卡片
        chart_card = SimpleCardWidget(self)
        c_layout = QVBoxLayout(chart_card)
        c_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        c_layout.setSpacing(SPACE_2)

        c_head = QHBoxLayout()
        self.chart_title = StrongBodyLabel("电池电量与输出功率趋势", chart_card)
        self.chart_hint = CaptionLabel("青色折线: 电池电量 (0~100%) | 橙黄填充面: 电脑输出负载 (W)", chart_card)
        self.chart_hint.setTextColor("#8a8886", "#9a9a9a")
        c_head.addWidget(self.chart_title)
        c_head.addStretch(1)
        c_head.addWidget(self.chart_hint)
        c_layout.addLayout(c_head)

        self.chart = HistoryChart(chart_card)
        self.chart.setMinimumHeight(280)
        c_layout.addWidget(self.chart)
        self.add(chart_card)

        # 底部操作栏
        actions = QWidget(self)
        row = QHBoxLayout(actions)
        row.setContentsMargins(0, SPACE_2, 0, 0)
        row.setSpacing(SPACE_2)
        row.addWidget(make_button(PrimaryPushButton, "刷新数据", actions, self.refresh))
        row.addWidget(make_button(PushButton, "导出历史 CSV", actions, self.export))
        row.addStretch(1)
        self.add(actions)
        self.add_stretch()

        self.refresh()

    def _set_range(self, hours: int) -> None:
        self.current_hours = hours
        self.refresh()

    def refresh(self) -> None:
        try:
            path = status_module.resolve_history_path(self.ctx.cfg, self.ctx.store.base_dir)
            points = status_module.history_series(self.current_hours, path)
            stats = status_module.history_summary(self.current_hours, path)
            self.apply(points, stats)
        except Exception:
            pass

    def apply(self, points: list[dict], stats: dict) -> None:
        self.chart.set_points(points)
        self.outages.set_value(str(stats.get("outages", 0)), "次")
        outage_min = stats.get("outage_minutes", stats.get("outage_sec", 0) / 60)
        self.outage_minutes.set_value(f"{outage_min:.1f}", "分钟")

        min_soc = stats.get("soc_min") if stats.get("soc_min") is not None else stats.get("min_soc")
        self.soc_min.set_value(f"{min_soc:.0f}" if min_soc is not None else "--", "%")

        avg_out = stats.get("out_w_avg") if stats.get("out_w_avg") is not None else stats.get("avg_out_w")
        self.avg_load.set_value(f"{avg_out:.0f}" if avg_out is not None else "--", "W")

        peak = stats.get("out_w_max", stats.get("max_out_w"))
        self.peak_load.set_value(f"{peak:.0f}" if peak is not None else "--", "W")

        wh = stats.get("est_wh")
        self.est_wh.set_value(f"{wh:.1f}" if wh is not None else "--", "Wh")

        samples = stats.get("rows", stats.get("samples", 0))
        first_t = stats.get("first_time", "")
        last_t = stats.get("last_time", "")
        if first_t and last_t:
            self.summary_badge.setText(f"有效采样: {samples} 条 · 区间: {first_t.split()[-1]} ~ {last_t.split()[-1]}")
        else:
            self.summary_badge.setText(f"有效采样: {samples} 条")

    def export(self) -> None:
        src = status_module.resolve_history_path(self.ctx.cfg, self.ctx.store.base_dir)
        if not src.exists():
            self.ctx.toast.emit("warning", "暂无历史 CSV 数据文件")
            return
        stamp = time.strftime("%Y%m%d_%H%M%S")
        dst = self.ctx.store.base_dir / f"history_export_{stamp}.csv"
        try:
            import shutil

            shutil.copy2(src, dst)
            self.ctx.toast.emit("success", f"已导出至: {dst.name}")
        except Exception as exc:
            self.ctx.toast.emit("error", f"导出失败: {exc}")
