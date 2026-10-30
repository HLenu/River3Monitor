/*
 * 市电心跳发送端 —— ESP8266 / ESP32 固件（Arduino IDE）
 * ====================================================
 *
 * 硬件：ESP8266（NodeMCU，约 10~15 元）或 ESP32（约 20 元）+ 一个 5V USB 充电头
 * 接法：充电头插在市电插座上 → USB 线给开发板供电 → 开发板上电即开始发心跳
 *       市电一断，开发板立刻断电，心跳停止；电脑端 1~3 秒内判定停电。
 *
 * 只走局域网 UDP，不连互联网、不需要账号。
 *
 * 使用步骤：
 *   1. Arduino IDE 里安装 ESP8266 或 ESP32 开发板支持；
 *   2. 改下面 4 个常量（WiFi 名/密码、电脑 IP、端口）；
 *   3. 选对开发板型号和串口，点上传；
 *   4. 电脑上跑：py -3 ecoflow_monitor.py probe   应能看到「收到 N 个心跳包」。
 *
 * 注意：本文件未在本机编译验证（沙箱里没有开发板工具链），逻辑很简单，如遇到编译问题告诉我。
 */

#if defined(ESP8266)
  #include <ESP8266WiFi.h>
  #include <WiFiUdp.h>
#elif defined(ESP32)
  #include <WiFi.h>
  #include <WiFiUdp.h>
#endif

// ======== 需要修改的部分 ========
const char* WIFI_SSID = "你的WiFi名称";
const char* WIFI_PASS = "你的WiFi密码";
const char* HOST_IP   = "192.168.1.100";  // 跑监控的那台电脑的局域网 IP
const uint16_t HOST_PORT = 9999;          // 与 config.toml 里 heartbeat.port 一致
// ===============================

WiFiUDP udp;
unsigned long lastSend = 0;
const unsigned long INTERVAL_MS = 1000;   // 每秒一个心跳

void connectWifi() {
  if (WiFi.status() == WL_CONNECTED) return;
  WiFi.mode(WIFI_STA);
  WiFi.begin(WIFI_SSID, WIFI_PASS);
  Serial.print("连接 WiFi");
  unsigned long start = millis();
  while (WiFi.status() != WL_CONNECTED && millis() - start < 30000) {
    delay(500);
    Serial.print(".");
  }
  Serial.println();
  if (WiFi.status() == WL_CONNECTED) {
    Serial.print("已连接，本机 IP：");
    Serial.println(WiFi.localIP());
  } else {
    Serial.println("WiFi 连接失败，10 秒后重试");
    delay(10000);
  }
}

void setup() {
  Serial.begin(115200);
  delay(200);
  connectWifi();
  udp.begin(0);   // 本地任意端口
  Serial.printf("开始向 %s:%u 发心跳\n", HOST_IP, HOST_PORT);
}

void loop() {
  if (WiFi.status() != WL_CONNECTED) connectWifi();

  unsigned long now = millis();
  if (now - lastSend >= INTERVAL_MS) {
    lastSend = now;
    udp.beginPacket(HOST_IP, HOST_PORT);
    udp.print("hb ");
    udp.print(millis());
    udp.endPacket();
  }
}
