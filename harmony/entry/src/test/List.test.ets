import localUnitTest from './LocalUnit.test';
import s3RelayTest from './S3Relay.test';

export default function testsuite() {
  localUnitTest();
  s3RelayTest();
}
