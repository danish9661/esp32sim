// Tiny host-bridge proof for esp32sim (S3 / C3 / C6).
// GPIO4 input is driven by the host; GPIO5 is driven by the guest.
// I2C0 @0x42 and GP-SPI2 are answered by the host bridge.
#include <Arduino.h>
#include <Wire.h>
#include <SPI.h>

static void hex_bytes(const char *tag, const uint8_t *p, size_t n) {
  Serial.print(tag);
  for (size_t i = 0; i < n; i++) {
    if (p[i] < 0x10) Serial.print('0');
    Serial.print(p[i], HEX);
  }
  Serial.println();
}

void setup() {
  Serial.begin(115200);
  delay(200);
  pinMode(4, INPUT);
  pinMode(5, OUTPUT);

  Serial.println("BRIDGE-START");
  // Guest output on GPIO5: the host bridge must capture both edges.
  digitalWrite(5, HIGH);
  delay(10);
  digitalWrite(5, LOW);

  // Wait for the host to drive GPIO4 high (up to ~5 s).
  int level = 0;
  for (int i = 0; i < 500; i++) {
    level = digitalRead(4);
    if (level) break;
    delay(10);
  }
  Serial.printf("GPIO4=%d\n", level);

  Wire.begin(6, 7);
  // A register-pointer write gives the host something to capture before the read.
  Wire.beginTransmission(0x42);
  Wire.write(0x10);
  Wire.endTransmission();
  Wire.requestFrom((uint8_t)0x42, (uint8_t)4);
  uint8_t i2c[4] = {0};
  size_t n = 0;
  while (Wire.available() && n < 4) i2c[n++] = Wire.read();
  hex_bytes("I2C=", i2c, n);

  SPI.begin(12, 13, 14, 15);
  SPI.beginTransaction(SPISettings(1000000, MSBFIRST, SPI_MODE0));
  const uint8_t tx[4] = {0x9a, 0xbc, 0xde, 0xf0};
  uint8_t rx[4] = {0};
  for (int i = 0; i < 4; i++) rx[i] = SPI.transfer(tx[i]);
  SPI.endTransaction();
  hex_bytes("SPI=", rx, 4);
  Serial.println("BRIDGE-DONE");
}

void loop() { delay(1000); }
