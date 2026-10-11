"""状态页：关键指标 + 趋势 + 最近事件 + 监控开关（重要操作突出）。"""

from __future__ import annotations

from PySide6.QtCore import Qt
from PySide6.QtWidgets import QHBoxLayout, QListWidget, QVBoxLayout, QWidget
from qfluentwidgets import (
    BodyLabel,
    CaptionLabel,
    InfoBar,
    InfoBarPosition,
    ListWidget,
    PrimaryPushButton,
    PushButton,
    SimpleCardWidget,
)

from app.design import SPACE_2, SPACE_3, SPACE_4, SPACE_5
from app.pages.base import BasePage
from app.widgets.chart import HistoryChart
from app.widgets.common import Metric, MetricRow, PageHeader, SectionLabel, make_button, make_label


class DashboardPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("dashboardPage", parent)
        self.ctx = ctx
        self._last_events: tuple[str, ...] = ()
        self._outage_notified = False

        self.add(PageHeader("状态", "睿3（EcoFlow RIVER 3）供电与电池实时状态"))

        self.soc = Metric("电池电量", "%")
        self.out_w = Metric("输出功率", "W")
        self.in_w = Metric("市电输入", "W")
        self.remain = Metric("预计可用", "")
        self.add(MetricRow([self.soc, self.out_w, self.in_w, self.remain]))

        self.summary = make_label(CaptionLabel, "尚未开始监控", self, wrap=True)
        self.summary.setTextColor("#6b6b6b", "#9a9a9a")
        self.add(self.summary)

        self.add(SectionLabel("最近 24 小时"))
        chart_card = SimpleCardWidget(self)
        chart_layout = QVBoxLayout(chart_card)
        chart_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        self.chart = HistoryChart(chart_card)
        chart_layout.addWidget(self.chart)
        self.add(chart_card)

        self.add(SectionLabel("最近事件"))
        self.events = ListWidget(self)
        self.events.setMinimumHeight(120)
        self.add(self.events)

        bar = QWidget(self)
        bar_layout = QHBoxLayout(bar)
        bar_layout.setContentsMargins(0, SPACE_2, 0, 0)
        bar_layout.setSpacing(SPACE_2)
        self.start_btn = make_button(PrimaryPushButton, "开始监控", bar, self._on_start)
        self.stop_btn = make_button(PushButton, "停止监控", bar, self._on_stop)
        self.refresh_btn = make_button(PushButton, "刷新历史", bar, self.refresh)
        bar_layout.addWidget(self.start_btn)
        bar_layout.addWidget(self.stop_btn)
        bar_layout.addStretch(1)
        bar_layout.addWidget(self.refresh_btn)
        self.add(bar)

        # 状态刷新由主窗口统一合并（≤400ms 一次）后调用 refresh()，
        # 这里不再各自订阅，避免同一帧里重复刷新多次。
        self.refresh()

    # -- 交互 --------------------------------------------------------------
    def _on_start(self) -> None:
        self.ctx.start_monitor()
        self.refresh()

    def _on_stop(self) -> None:
        self.ctx.stop_monitor()
        self.refresh()

    def refresh(self) -> None:
        status = self.ctx.status
        self.soc.set_value("--" if status.soc is None else f"{status.soc:.0f}", "%")
        self.out_w.set_value("--" if status.out_w is None else f"{status.out_w:.0f}", "W")
        self.in_w.set_value("--" if status.in_w is None else f"{status.in_w:.0f}", "W")
        self.remain.set_value(status.remain or "--", "")

        running = self.ctx.monitor_running()
        grid = status.grid or "未知"
        if running:
            run_text = "监控运行中"
        elif "后台监控" in status.source:
            # 数据来自计划任务里的后台监控（界面自己没开），别说成「未运行」
            run_text = "后台监控运行中（本界面未单独监控）"
        else:
            run_text = "未运行"
        summary = (
            f"运行状态：{run_text}　供电：{grid}"
            + (f"　设备：{status.device}" if status.device else "")
            + (f"　通道：{status.source}" if status.source else "")
            + (f"　更新：{status.updated}" if status.updated else "")
        )
        if status.soc is None:
            summary += "　提示：点「开始监控」后这里会显示实时数据"
        if self.summary.text() != summary:
            self.summary.setText(summary)
        self.start_btn.setEnabled(not running)
        self.stop_btn.setEnabled(running)

        if status.grid_ok is False and not self._outage_notified:
            self._outage_notified = True
            InfoBar.warning(
                title="市电中断",
                content="睿3 正在用电池给电脑供电，请留意电量并及时保存工作。",
                orient=Qt.Orientation.Horizontal,
                isClosable=True,
                position=InfoBarPosition.TOP,
                duration=5000,
                parent=self,
            )
        elif status.grid_ok is True:
            self._outage_notified = False

        events = tuple(status.events[:8])
        if events != self._last_events:          # 只在事件真的变化时重建列表
            self._last_events = events
            self.events.clear()
            for event in (events or ("（暂无事件）",)):
                self.events.addItem(event)

    def refresh_chart(self, points: list[dict]) -> None:
        self.chart.set_points(points)
