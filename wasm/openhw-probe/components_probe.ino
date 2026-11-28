// Component-matrix guest for the esp32sim host bridge (S3 / C3 / C6).
// Every printed needle is checked against host-observed bridge state by
// wasm/openhw-probe/components-proof.mjs.
#include <Arduino.h>
#include <Wire.h>
#include <SPI.h>
#include <ESP_I2S.h>

// Classic ESP32 uses GPIO6..11 for the flash; move the host-driven devices to
// its conventional I2C/ADC pins while keeping the same serial needles.
#ifdef CONFIG_IDF_TARGET_ESP32
#define I2C_SDA 21
#define I2C_SCL 22
#define ADC_PIN 35
#else
#define I2C_SDA 6
#define I2C_SCL 7
#define ADC_PIN 2
#endif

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
  delay(100);
  pinMode(4, INPUT);
  pinMode(5, OUTPUT);
  Serial.println("COMP-START");

  // GPIO LED + button.
  digitalWrite(5, HIGH);
  delay(5);
  digitalWrite(5, LOW);
  int level = 0;
  for (int i = 0; i < 500; i++) { level = digitalRead(4); if (level) break; delay(10); }
  Serial.printf("BTN=%d\n", level);

  // ADC potentiometer: host supplies a raw 12-bit count on GPIO2 (ADC1).
  Serial.printf("ADC=%d\n", analogRead(ADC_PIN));

  // PWM actuator: 1 kHz, 8-bit, duty 26 on GPIO16 (50 Hz / 8-bit is not
  // representable with this clock configuration on all three chips).
  ledcAttach(16, 1000, 8);
  ledcWrite(16, 26);
  Serial.println("PWM=ATTACHED");

  Wire.begin(I2C_SDA, I2C_SCL);
  // I2C EEPROM: register pointer write 0x10, then four host-supplied bytes.
  Wire.beginTransmission(0x42);
  Wire.write(0x10);
  Wire.endTransmission();
  Wire.requestFrom((uint8_t)0x42, (uint8_t)4);
  uint8_t eeprom[4] = {0}; size_t n = 0;
  while (Wire.available() && n < 4) eeprom[n++] = Wire.read();
  hex_bytes("EEPROM=", eeprom, n);

  // I2C display-like sink: 0x00 control byte + 16 framebuffer bytes at 0x3C.
  Wire.beginTransmission(0x3C);
  Wire.write(0x00);
  for (uint8_t i = 0; i < 16; i++) Wire.write((uint8_t)(0xa0 + i));
  Wire.endTransmission();
  Serial.println("SSD1306=OK");

  // SPI shift register / display: 8 MOSI bytes and 8 host MISO bytes.
  const uint8_t tx[8] = {0x9a, 0xbc, 0xde, 0xf0, 0x01, 0x02, 0x03, 0x04};
  uint8_t rx[8] = {0};
  SPI.begin(12, 13, 14, 15);
  SPI.beginTransaction(SPISettings(1000000, MSBFIRST, SPI_MODE0));
  for (int i = 0; i < 8; i++) rx[i] = SPI.transfer(tx[i]);
  SPI.endTransaction();
  hex_bytes("MAX7219=", rx, 8);

  // I2S audio: host pushes a known stereo PCM frame; guest reads one sample.
  I2SClass i2s;
  i2s.setPins(18, 19, -1, 20);
  bool i2sOk = i2s.begin(I2S_MODE_STD, 44100, I2S_DATA_BIT_WIDTH_16BIT, I2S_SLOT_MODE_MONO);
  int16_t sample = 0x7fff;
  size_t got = i2sOk ? i2s.readBytes((char *)&sample, 2) : 0;
  Serial.printf("I2S=%d,%d\n", (int)got, (int)sample);
  if (i2sOk) i2s.end();

  Serial.println("COMP-DONE");
}

void loop() { delay(1000); }
