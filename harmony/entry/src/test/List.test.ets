import localUnitTest from './LocalUnit.test';
import s3RelayTest from './S3Relay.test';
import s3SettingsTest from './S3Settings.test';
import s3ObjectTest from './S3Object.test';

export default function testsuite() {
  localUnitTest();
  s3RelayTest();
  s3SettingsTest();
  s3ObjectTest();
}
