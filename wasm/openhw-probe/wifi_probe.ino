// WiFi station + TCP/HTTP round trip for the esp32sim host bridge proof.
#include <Arduino.h>
#include <WiFi.h>
#include <HTTPClient.h>

void setup() {
  Serial.begin(115200);
  delay(100);
  Serial.println("WIFI-START");
  WiFi.mode(WIFI_STA);
  WiFi.begin("esp32sim", "esp32sim-pass");
  const unsigned long deadline = millis() + 20000;
  while (WiFi.status() != WL_CONNECTED && millis() < deadline) delay(50);
  if (WiFi.status() != WL_CONNECTED) { Serial.println("WIFI=FAILED"); return; }
  Serial.printf("WIFI=CONNECTED ip=%s gw=%s\n", WiFi.localIP().toString().c_str(), WiFi.gatewayIP().toString().c_str());

  HTTPClient http;
  if (!http.begin("http://openhw.test:8099/")) { Serial.println("HTTP=BEGIN-FAILED"); return; }
  int code = http.GET();
  String payload = http.getString();
  Serial.printf("HTTP=%d,%s\n", code, payload.c_str());
  http.end();
  Serial.println("WIFI-DONE");
}

void loop() { delay(1000); }
