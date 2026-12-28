<?xml version="1.0" encoding="UTF-8"?>
<!-- Inspection example for Energy Protocol Tester. No connection addresses or type templates. -->
<SCL xmlns="http://www.iec.ch/61850/2003/SCL">
  <Header id="GOOSE-Lab"/>
  <Communication>
    <SubNetwork name="Lab" type="8-MMS">
      <ConnectedAP iedName="Bay" apName="A1">
        <GSE ldInst="1" cbName="Trip">
          <Address>
            <P type="MAC-Address">01-0C-CD-01-00-01</P>
            <P type="APPID">1001</P>
            <P type="VLAN-ID">064</P>
            <P type="VLAN-PRIORITY">4</P>
          </Address>
        </GSE>
        <GSE ldInst="2" cbName="Position">
          <Address>
            <P type="MAC-Address">01-0C-CD-01-00-02</P>
            <P type="APPID">1002</P>
            <P type="VLAN-ID">065</P>
            <P type="VLAN-PRIORITY">4</P>
          </Address>
        </GSE>
        <GSE ldInst="3" cbName="Alarm">
          <Address>
            <P type="MAC-Address">01-0C-CD-01-00-03</P>
            <P type="APPID">1003</P>
          </Address>
        </GSE>
      </ConnectedAP>
    </SubNetwork>
  </Communication>
  <IED name="Bay">
    <AccessPoint name="A1">
      <Server>
        <LDevice inst="1">
          <LN0 lnClass="LLN0" inst="">
            <DataSet name="TripSet">
              <FCDA ldInst="1" lnClass="GGIO" lnInst="1" doName="Ind1" daName="stVal" fc="ST"/>
              <FCDA ldInst="1" lnClass="GGIO" lnInst="1" doName="IntIn1" daName="stVal" fc="ST"/>
              <FCDA ldInst="1" lnClass="GGIO" lnInst="1" doName="Ind1" daName="t" fc="ST"/>
            </DataSet>
            <GSEControl name="Trip" type="GOOSE" datSet="TripSet" confRev="1" appID="Trip"/>
          </LN0>
          <LN lnClass="GGIO" inst="1"/>
        </LDevice>
        <LDevice inst="2">
          <LN0 lnClass="LLN0" inst="">
            <DataSet name="PositionSet">
              <FCDA ldInst="2" lnClass="GGIO" lnInst="1" doName="Ind1" daName="stVal" fc="ST"/>
              <FCDA ldInst="2" lnClass="GGIO" lnInst="1" doName="StrIn1" daName="stVal" fc="ST"/>
              <FCDA ldInst="2" lnClass="GGIO" lnInst="1" doName="Ind1" daName="t" fc="ST"/>
            </DataSet>
            <GSEControl name="Position" type="GOOSE" datSet="PositionSet" confRev="1" appID="Position"/>
          </LN0>
          <LN lnClass="GGIO" inst="1"/>
        </LDevice>
        <LDevice inst="3">
          <LN0 lnClass="LLN0" inst="">
            <DataSet name="AlarmSet">
              <FCDA ldInst="3" lnClass="GGIO" lnInst="1" doName="Ind1" daName="stVal" fc="ST"/>
              <FCDA ldInst="3" lnClass="GGIO" lnInst="1" doName="AnIn1" daName="mag.f" fc="MX"/>
              <FCDA ldInst="3" lnClass="GGIO" lnInst="1" doName="Ind1" daName="t" fc="ST"/>
            </DataSet>
            <GSEControl name="Alarm" type="GOOSE" datSet="AlarmSet" confRev="1" appID="Alarm"/>
          </LN0>
          <LN lnClass="GGIO" inst="1"/>
        </LDevice>
      </Server>
    </AccessPoint>
  </IED>
</SCL>
