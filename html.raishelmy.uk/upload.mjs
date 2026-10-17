import { S3Client } from "@aws-sdk/client-s3";
import { Upload } from "@aws-sdk/lib-storage";
import { createReadStream } from "node:fs";
const e = process.env;
const s3 = new S3Client({ region: "auto", endpoint: e.R2_S3_ENDPOINT,
  credentials: { accessKeyId: e.R2_ACCESS_KEY_ID, secretAccessKey: e.R2_SECRET_ACCESS_KEY } });
await new Upload({ client: s3, partSize: 32 * 1024 * 1024, queueSize: 4,
  params: { Bucket: "tokentitans-dl", Key: "tokentitans.tar.gz", Body: createReadStream("../tokentitans.tar.gz"), ContentType: "application/gzip" } }).done();
console.log("uploaded");
