#define PIN 4
uint8_t d[5]={0,0,0,0,0};
void setup(){Serial.begin(115200);pinMode(PIN,OUTPUT);digitalWrite(PIN,HIGH);delay(50);Serial.println("DHT_READY");}
void loop(){
  digitalWrite(PIN,LOW); delayMicroseconds(18000);
  digitalWrite(PIN,HIGH); pinMode(PIN,INPUT);
  uint32_t t=micros();
  while(digitalRead(PIN)==HIGH && micros()-t<5000){}
  while(digitalRead(PIN)==LOW && micros()-t<5000){}
  for(int b=0;b<40;b++){
    uint32_t s=micros();
    while(digitalRead(PIN)==LOW && micros()-s<5000){}
    uint32_t h=micros();
    while(digitalRead(PIN)==HIGH && micros()-h<5000){}
    if(micros()-h>600) d[b/8]|=(uint8_t)(1<<(7-(b%8)));
  }
  uint8_t ck=(uint8_t)(d[0]+d[1]+d[2]+d[3]);
  Serial.print("DHT22_H:");Serial.print((d[0]<<8)|d[1]);Serial.print(" T:");Serial.print((d[2]<<8)|d[3]);Serial.print(" CK:");Serial.print(d[4]);Serial.print(" OK:");Serial.println(ck==d[4]?1:0);
  Serial.println("DHT_DONE");
  while(1){delay(1000);}
}
