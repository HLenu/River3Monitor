"""现代监控仪表盘：Windows 11 Fluent 视觉 + Home Assistant 能源流转 + Uptime Kuma 状态时间线。"""

from __future__ import annotations

import time
from PySide6.QtCore import Qt
from PySide6.QtGui import QFont
from PySide6.QtWidgets import QHBoxLayout, QListWidgetItem, QVBoxLayout, QWidget
from qfluentwidgets import (
    CaptionLabel,
    FluentIcon,
    IconWidget,
    InfoBar,
    InfoBarPosition,
    ListWidget,
    PrimaryPushButton,
    ProgressBar,
    PushButton,
    SimpleCardWidget,
    StrongBodyLabel,
    SubtitleLabel,
    TitleLabel,
)

from app.design import SPACE_1, SPACE_2, SPACE_3
from app.pages.base import BasePage
from app.widgets.common import Metric, make_button
from app.widgets.uptime_bar import UptimeTimelineBar


class EnergyNodeCard(SimpleCardWidget):
    """Home Assistant 风格能源节点卡片（市电输入 / 电池中枢 / 负载输出）"""

    def __init__(self, title: str, icon: FluentIcon, parent=None, is_center: bool = False):
        super().__init__(parent)
        self.is_center = is_center
        layout = QVBoxLayout(self)
        layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        layout.setSpacing(SPACE_2)

        # 标头行
        head_row = QHBoxLayout()
        head_row.setSpacing(SPACE_2)
        self.icon_widget = IconWidget(icon, self)
        self.icon_widget.setFixedSize(20, 20)
        self.title_label = CaptionLabel(title, self)
        self.title_label.setTextColor("#8a8886", "#a0a0a0")
        head_row.addWidget(self.icon_widget)
        head_row.addWidget(self.title_label)
        head_row.addStretch(1)
        layout.addLayout(head_row)

        # 核心指标
        self.val_label = TitleLabel("--", self)
        if is_center:
            self.val_label.setFont(QFont("Segoe UI Variable Display", 28, QFont.Weight.Bold))
        else:
            self.val_label.setFont(QFont("Segoe UI Variable Display", 22, QFont.Weight.Bold))
        layout.addWidget(self.val_label)

        # 状态/辅助标签
        self.sub_label = CaptionLabel("", self)
        self.sub_label.setTextColor("#5a5a5a", "#b0b0b0")
        layout.addWidget(self.sub_label)

        # 进度条（仅中枢电池节点显示）
        self.bar = ProgressBar(self)
        self.bar.setFixedHeight(5)
        self.bar.setValue(0)
        if not is_center:
            self.bar.setVisible(False)
        layout.addWidget(self.bar)

    def set_content(self, value: str, sub: str = "", progress: int | None = None, color: str | None = None) -> None:
        self.val_label.setText(value)
        if color:
            self.val_label.setStyleSheet(f"color: {color};")
        else:
            self.val_label.setStyleSheet("")
        self.sub_label.setText(sub)
        if progress is not None and self.is_center:
            self.bar.setVisible(True)
            self.bar.setValue(max(0, min(100, progress)))


class DashboardPage(BasePage):
    def __init__(self, ctx, parent=None):
        super().__init__("dashboardPage", parent)
        self.ctx = ctx
        self._last_events: tuple[str, ...] = ()
        self._outage_notified = False

        # --- 1. 顶部 Header 状态栏 (Fluent 紧凑布局) ---
        header_card = QWidget(self)
        h_layout = QHBoxLayout(header_card)
        h_layout.setContentsMargins(0, 0, 0, SPACE_2)

        title_box = QVBoxLayout()
        title_box.setSpacing(2)
        self.main_title = SubtitleLabel("供电监控仪表盘", header_card)
        self.main_sub = CaptionLabel("EcoFlow RIVER 3 实时工况、能源流向与电网可用性", header_card)
        self.main_sub.setTextColor("#7a7a7a", "#9a9a9a")
        title_box.addWidget(self.main_title)
        title_box.addWidget(self.main_sub)
        h_layout.addLayout(title_box)
        h_layout.addStretch(1)

        # 状态药丸徽章
        self.grid_pill = CaptionLabel("● 市电正常", header_card)
        self.grid_pill.setStyleSheet(
            "background: rgba(16, 124, 65, 0.15); color: #107c41; "
            "padding: 4px 12px; border-radius: 12px; font-weight: bold;"
        )
        self.mode_pill = CaptionLabel("后台持续守护中", header_card)
        self.mode_pill.setStyleSheet(
            "background: rgba(0, 103, 192, 0.12); color: #0067c0; "
            "padding: 4px 12px; border-radius: 12px;"
        )
        h_layout.addWidget(self.grid_pill)
        h_layout.addWidget(self.mode_pill)
        self.add(header_card)

        # --- 2. Home Assistant 能源流转拓扑卡片组 ---
        flow_container = QWidget(self)
        flow_layout = QHBoxLayout(flow_container)
        flow_layout.setContentsMargins(0, 0, 0, SPACE_2)
        flow_layout.setSpacing(SPACE_3)

        self.card_grid = EnergyNodeCard("市电输入 (Grid In)", FluentIcon.POWER_BUTTON, flow_container)
        self.card_battery = EnergyNodeCard("睿 3 电池储能 (RIVER 3)", FluentIcon.HEART, flow_container, is_center=True)
        self.card_load = EnergyNodeCard("电脑负载 (PC Load)", FluentIcon.APPLICATION, flow_container)

        flow_layout.addWidget(self.card_grid, 1)
        flow_layout.addWidget(self.card_battery, 1)
        flow_layout.addWidget(self.card_load, 1)
        self.add(flow_container)

        # --- 3. Uptime Kuma 风格供电连续性状态条 ---
        timeline_card = SimpleCardWidget(self)
        t_layout = QVBoxLayout(timeline_card)
        t_layout.setContentsMargins(SPACE_3, SPACE_2, SPACE_3, SPACE_2)
        t_layout.setSpacing(SPACE_1)

        t_header = QHBoxLayout()
        t_title = StrongBodyLabel("供电稳定性时间线 (最近 24 小时)", timeline_card)
        self.uptime_label = CaptionLabel("电网可用率: 100.0%", timeline_card)
        self.uptime_label.setTextColor("#107c41", "#6ccb5f")
        t_header.addWidget(t_title)
        t_header.addStretch(1)
        t_header.addWidget(self.uptime_label)
        t_layout.addLayout(t_header)

        self.timeline_bar = UptimeTimelineBar(slots=60, parent=timeline_card)
        t_layout.addWidget(self.timeline_bar)
        self.add(timeline_card)

        # --- 4. 24 小时供电概况 (替代重复的图表) ---
        stats_card = SimpleCardWidget(self)
        s_layout = QVBoxLayout(stats_card)
        s_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        s_layout.setSpacing(SPACE_2)

        s_head = QHBoxLayout()
        s_title = StrongBodyLabel("最近 24 小时供电统计概览", stats_card)
        self.btn_goto_history = PushButton("查看详细曲线与分析 ↗", stats_card)
        self.btn_goto_history.clicked.connect(self._on_view_history)
        s_head.addWidget(s_title)
        s_head.addStretch(1)
        s_head.addWidget(self.btn_goto_history)
        s_layout.addLayout(s_head)

        metrics_row = QHBoxLayout()
        metrics_row.setSpacing(SPACE_3)
        self.stat_outages = Metric("停电次数", "次", stats_card)
        self.stat_duration = Metric("停电总时长", "分钟", stats_card)
        self.stat_min_soc = Metric("最低电量", "%", stats_card)
        self.stat_peak_load = Metric("峰值输出", "W", stats_card)
        metrics_row.addWidget(self.stat_outages)
        metrics_row.addWidget(self.stat_duration)
        metrics_row.addWidget(self.stat_min_soc)
        metrics_row.addWidget(self.stat_peak_load)
        s_layout.addLayout(metrics_row)
        self.add(stats_card)

        # --- 5. Uptime Kuma 风格近期告警与事件 ---
        events_card = SimpleCardWidget(self)
        ev_layout = QVBoxLayout(events_card)
        ev_layout.setContentsMargins(SPACE_3, SPACE_3, SPACE_3, SPACE_3)
        ev_layout.setSpacing(SPACE_2)
        ev_layout.addWidget(StrongBodyLabel("系统事件与告警记录", events_card))

        self.events_list = ListWidget(events_card)
        self.events_list.setMinimumHeight(110)
        self.events_list.setMaximumHeight(150)
        self.events = self.events_list
        ev_layout.addWidget(self.events_list)
        self.add(events_card)

        # --- 6. 底部控制栏 ---
        bar = QWidget(self)
        bar_layout = QHBoxLayout(bar)
        bar_layout.setContentsMargins(0, SPACE_2, 0, 0)
        bar_layout.setSpacing(SPACE_2)
        self.refresh_btn = make_button(PrimaryPushButton, "立即刷新", bar, self.refresh)
        self.history_btn = make_button(PushButton, "历史分析", bar, self._on_view_history)
        bar_layout.addWidget(self.refresh_btn)
        bar_layout.addWidget(self.history_btn)
        bar_layout.addStretch(1)
        self.add(bar)

        self.refresh()

    def _on_view_history(self) -> None:
        win = self.window()
        if hasattr(win, "history") and hasattr(win, "switchTo"):
            win.switchTo(win.history)

    def refresh(self) -> None:
        status = self.ctx.status
        running = self.ctx.monitor_running()

        # 1. 刷新市电输入卡片
        in_w = status.in_w
        in_text = f"{in_w:.0f} W" if in_w is not None else "-- W"
        grid_state = status.grid or "未知"
        if status.grid_ok is True:
            self.card_grid.set_content(in_text, "供电正常 (AC在线)", color="#107c41")
            self.grid_pill.setText("● 市电在线")
            self.grid_pill.setStyleSheet(
                "background: rgba(16, 124, 65, 0.15); color: #107c41; "
                "padding: 4px 12px; border-radius: 12px; font-weight: bold;"
            )
            self._outage_notified = False
        elif status.grid_ok is False:
            self.card_grid.set_content(in_text, "市电中断 (已断电)", color="#d83b01")
            self.grid_pill.setText("⚠️ 停电运行中")
            self.grid_pill.setStyleSheet(
                "background: rgba(216, 59, 1, 0.18); color: #d83b01; "
                "padding: 4px 12px; border-radius: 12px; font-weight: bold;"
            )
            if not self._outage_notified:
                self._outage_notified = True
                InfoBar.warning(
                    title="市电供电中断",
                    content="睿 3 已自动切换至电池逆变供电，台式机目前运行正常，请注意保存工作。",
                    orient=Qt.Orientation.Horizontal,
                    isClosable=True,
                    position=InfoBarPosition.TOP,
                    duration=6000,
                    parent=self,
                )
        else:
            hint_txt = "通信中断 (设备离线)" if ("超时" in grid_state or "中断" in grid_state or "离线" in grid_state) else f"电网状态: {grid_state}"
            self.card_grid.set_content(in_text, hint_txt, color="#8a8886")
            pill_text = "○ 通信中断 (离线)" if ("超时" in grid_state or "中断" in grid_state or "离线" in grid_state) else "○ 状态未知"
            self.grid_pill.setText(pill_text)
            self.grid_pill.setStyleSheet(
                "background: rgba(138, 136, 134, 0.15); color: #8a8886; "
                "padding: 4px 12px; border-radius: 12px;"
            )

        # 2. 刷新电池中枢卡片
        soc = status.soc
        soc_text = f"{soc:.0f}%" if soc is not None else "--"
        sub_parts = []
        if status.remain:
            sub_parts.append(f"预计可用 {status.remain}")
        if status.temp is not None:
            sub_parts.append(f"电芯 {status.temp:.0f}°C")
        if not sub_parts:
            sub_parts.append("等待设备遥测")

        # 电池颜色规范：>50%绿，20-50%黄，<20%红
        soc_color = None
        if soc is not None:
            if soc > 50:
                soc_color = "#107c41"
            elif soc >= 20:
                soc_color = "#c19c00"
            else:
                soc_color = "#d83b01"

        self.card_battery.set_content(
            soc_text,
            " · ".join(sub_parts),
            progress=int(soc) if soc is not None else 0,
            color=soc_color,
        )

        # 3. 刷新负载输出卡片
        out_w = status.out_w
        out_text = f"{out_w:.0f} W" if out_w is not None else "-- W"
        channel_name = status.source or "就绪"
        self.card_load.set_content(out_text, f"输出端口就绪 · 通道: {channel_name}")

        # 4. 刷新模式胶囊
        if running:
            self.mode_pill.setText("GUI 独立监控运行中")
            self.mode_pill.setStyleSheet("background: rgba(0, 103, 192, 0.15); color: #0067c0; padding: 4px 12px; border-radius: 12px;")
        elif "后台监控" in status.source or "计划任务" in status.source:
            self.mode_pill.setText("Windows 计划任务持续守护中")
            self.mode_pill.setStyleSheet("background: rgba(16, 124, 65, 0.15); color: #107c41; padding: 4px 12px; border-radius: 12px;")
        else:
            self.mode_pill.setText("后台计划任务运行中")
            self.mode_pill.setStyleSheet("background: rgba(16, 124, 65, 0.15); color: #107c41; padding: 4px 12px; border-radius: 12px;")

        # 5. 刷新事件列表 (Uptime Kuma 风格)
        events = tuple(status.events[:12])
        if events != self._last_events:
            self._last_events = events
            self.events_list.clear()
            for event in (events or ("（暂无系统告警事件）",)):
                self.events_list.addItem(event)

    def refresh_chart(self, points: list[dict], stats: dict | None = None) -> None:
        self.timeline_bar.set_samples(points)
        self.uptime_label.setText(f"电网可用率: {self.timeline_bar.uptime_pct:.1f}%")
        if stats:
            self._apply_quick_stats(stats)

    def _apply_quick_stats(self, stats: dict) -> None:
        self.stat_outages.set_value(str(stats.get("outages", 0)), "次")
        dur = stats.get("outage_minutes", 0)
        self.stat_duration.set_value(f"{dur:.1f}", "分钟")
        soc_min = stats.get("soc_min")
        self.stat_min_soc.set_value(f"{soc_min:.0f}" if soc_min is not None else "--", "%")
        peak = stats.get("out_w_max")
        self.stat_peak_load.set_value(f"{peak:.0f}" if peak is not None else "--", "W")
