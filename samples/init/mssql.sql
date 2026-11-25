USE shop;
GO
CREATE TABLE customers (id INT PRIMARY KEY, name NVARCHAR(50) NOT NULL, city NVARCHAR(30), grade NVARCHAR(10) DEFAULT N'일반', joined_at DATE);
GO
CREATE TABLE products (id INT PRIMARY KEY, name NVARCHAR(100) NOT NULL, category NVARCHAR(30), price DECIMAL(12,0) NOT NULL, stock INT DEFAULT 0);
GO
CREATE TABLE orders (id INT PRIMARY KEY, customer_id INT NOT NULL REFERENCES customers(id), ordered_at DATE NOT NULL, status NVARCHAR(20) NOT NULL);
GO
CREATE TABLE order_items (order_id INT NOT NULL REFERENCES orders(id), product_id INT NOT NULL REFERENCES products(id), qty INT NOT NULL, unit_price DECIMAL(12,0) NOT NULL, PRIMARY KEY (order_id, product_id));
GO
CREATE INDEX ix_orders_customer ON orders(customer_id);
GO
INSERT INTO customers VALUES (1, N'김민준', N'서울', N'VIP', '2025-02-04');
GO
INSERT INTO customers VALUES (2, N'이서연', N'부산', N'일반', '2025-03-07');
GO
INSERT INTO customers VALUES (3, N'박도윤', N'대구', N'일반', '2025-04-10');
GO
INSERT INTO customers VALUES (4, N'최지우', N'인천', N'VIP', '2025-05-13');
GO
INSERT INTO customers VALUES (5, N'정하준', N'광주', N'일반', '2025-06-16');
GO
INSERT INTO customers VALUES (6, N'강서윤', N'대전', N'일반', '2025-07-19');
GO
INSERT INTO customers VALUES (7, N'조예준', N'울산', N'휴면', '2025-08-22');
GO
INSERT INTO customers VALUES (8, N'윤지아', N'수원', N'일반', '2025-09-25');
GO
INSERT INTO customers VALUES (9, N'장시우', N'성남', N'VIP', '2025-10-28');
GO
INSERT INTO customers VALUES (10, N'임하은', N'제주', N'일반', '2025-11-03');
GO
INSERT INTO customers VALUES (11, N'한주원', N'서울', N'일반', '2025-12-06');
GO
INSERT INTO customers VALUES (12, N'오채원', N'부산', N'일반', '2025-01-09');
GO
INSERT INTO products VALUES (1, N'기계식 키보드', N'주변기기', 129000, 22);
GO
INSERT INTO products VALUES (2, N'무선 마우스', N'주변기기', 45000, 39);
GO
INSERT INTO products VALUES (3, N'27인치 모니터', N'디스플레이', 389000, 56);
GO
INSERT INTO products VALUES (4, N'USB-C 허브', N'주변기기', 59000, 13);
GO
INSERT INTO products VALUES (5, N'노트북 거치대', N'액세서리', 35000, 30);
GO
INSERT INTO products VALUES (6, N'웹캠 FHD', N'주변기기', 79000, 47);
GO
INSERT INTO products VALUES (7, N'SSD 1TB', N'저장장치', 139000, 64);
GO
INSERT INTO products VALUES (8, N'블루투스 스피커', N'음향', 99000, 21);
GO
INSERT INTO products VALUES (9, N'노이즈캔슬링 헤드폰', N'음향', 329000, 38);
GO
INSERT INTO products VALUES (10, N'모니터암', N'액세서리', 89000, 55);
GO
INSERT INTO orders VALUES (1, 6, '2026-03-13', N'취소');
GO
INSERT INTO orders VALUES (2, 2, '2026-06-19', N'주문완료');
GO
INSERT INTO orders VALUES (3, 4, '2026-02-18', N'배송완료');
GO
INSERT INTO orders VALUES (4, 4, '2026-11-21', N'배송완료');
GO
INSERT INTO orders VALUES (5, 7, '2026-01-08', N'주문완료');
GO
INSERT INTO orders VALUES (6, 10, '2026-05-18', N'취소');
GO
INSERT INTO orders VALUES (7, 10, '2026-11-07', N'배송완료');
GO
INSERT INTO orders VALUES (8, 2, '2026-10-02', N'배송완료');
GO
INSERT INTO orders VALUES (9, 9, '2026-07-25', N'배송완료');
GO
INSERT INTO orders VALUES (10, 4, '2026-03-23', N'배송중');
GO
INSERT INTO orders VALUES (11, 9, '2026-08-11', N'취소');
GO
INSERT INTO orders VALUES (12, 7, '2026-03-25', N'배송완료');
GO
INSERT INTO orders VALUES (13, 1, '2026-11-03', N'배송완료');
GO
INSERT INTO orders VALUES (14, 8, '2026-02-27', N'주문완료');
GO
INSERT INTO orders VALUES (15, 12, '2026-05-21', N'배송완료');
GO
INSERT INTO orders VALUES (16, 8, '2026-06-06', N'배송완료');
GO
INSERT INTO orders VALUES (17, 4, '2026-05-05', N'취소');
GO
INSERT INTO orders VALUES (18, 8, '2026-02-06', N'배송완료');
GO
INSERT INTO orders VALUES (19, 9, '2026-05-23', N'배송완료');
GO
INSERT INTO orders VALUES (20, 3, '2026-03-08', N'취소');
GO
INSERT INTO orders VALUES (21, 10, '2026-03-09', N'배송완료');
GO
INSERT INTO orders VALUES (22, 9, '2026-06-20', N'배송완료');
GO
INSERT INTO orders VALUES (23, 11, '2026-01-15', N'취소');
GO
INSERT INTO orders VALUES (24, 11, '2026-07-02', N'배송중');
GO
INSERT INTO orders VALUES (25, 3, '2026-02-11', N'배송완료');
GO
INSERT INTO orders VALUES (26, 10, '2026-03-18', N'주문완료');
GO
INSERT INTO orders VALUES (27, 10, '2026-07-05', N'취소');
GO
INSERT INTO orders VALUES (28, 2, '2026-08-15', N'배송완료');
GO
INSERT INTO orders VALUES (29, 12, '2026-06-24', N'배송완료');
GO
INSERT INTO orders VALUES (30, 9, '2026-06-05', N'취소');
GO
INSERT INTO orders VALUES (31, 5, '2026-09-12', N'배송중');
GO
INSERT INTO orders VALUES (32, 6, '2026-11-08', N'배송완료');
GO
INSERT INTO orders VALUES (33, 12, '2026-04-07', N'배송완료');
GO
INSERT INTO orders VALUES (34, 8, '2026-05-07', N'취소');
GO
INSERT INTO orders VALUES (35, 2, '2026-04-16', N'배송중');
GO
INSERT INTO orders VALUES (36, 1, '2026-08-21', N'배송완료');
GO
INSERT INTO orders VALUES (37, 3, '2026-07-26', N'취소');
GO
INSERT INTO orders VALUES (38, 12, '2026-02-24', N'배송중');
GO
INSERT INTO orders VALUES (39, 3, '2026-10-15', N'취소');
GO
INSERT INTO orders VALUES (40, 8, '2026-11-12', N'배송중');
GO
INSERT INTO order_items VALUES (1, 2, 3, 45000);
GO
INSERT INTO order_items VALUES (2, 4, 2, 59000);
GO
INSERT INTO order_items VALUES (2, 1, 2, 129000);
GO
INSERT INTO order_items VALUES (2, 2, 1, 45000);
GO
INSERT INTO order_items VALUES (3, 10, 1, 89000);
GO
INSERT INTO order_items VALUES (4, 10, 3, 89000);
GO
INSERT INTO order_items VALUES (5, 3, 1, 389000);
GO
INSERT INTO order_items VALUES (5, 5, 3, 35000);
GO
INSERT INTO order_items VALUES (5, 7, 1, 139000);
GO
INSERT INTO order_items VALUES (6, 2, 3, 45000);
GO
INSERT INTO order_items VALUES (7, 9, 3, 329000);
GO
INSERT INTO order_items VALUES (8, 8, 3, 99000);
GO
INSERT INTO order_items VALUES (9, 10, 2, 89000);
GO
INSERT INTO order_items VALUES (9, 8, 2, 99000);
GO
INSERT INTO order_items VALUES (10, 10, 2, 89000);
GO
INSERT INTO order_items VALUES (11, 5, 1, 35000);
GO
INSERT INTO order_items VALUES (11, 2, 3, 45000);
GO
INSERT INTO order_items VALUES (12, 8, 2, 99000);
GO
INSERT INTO order_items VALUES (13, 6, 3, 79000);
GO
INSERT INTO order_items VALUES (13, 10, 2, 89000);
GO
INSERT INTO order_items VALUES (13, 9, 3, 329000);
GO
INSERT INTO order_items VALUES (14, 8, 1, 99000);
GO
INSERT INTO order_items VALUES (14, 2, 3, 45000);
GO
INSERT INTO order_items VALUES (15, 8, 3, 99000);
GO
INSERT INTO order_items VALUES (15, 5, 2, 35000);
GO
INSERT INTO order_items VALUES (15, 7, 1, 139000);
GO
INSERT INTO order_items VALUES (16, 8, 1, 99000);
GO
INSERT INTO order_items VALUES (17, 7, 2, 139000);
GO
INSERT INTO order_items VALUES (18, 9, 1, 329000);
GO
INSERT INTO order_items VALUES (18, 5, 2, 35000);
GO
INSERT INTO order_items VALUES (19, 7, 1, 139000);
GO
INSERT INTO order_items VALUES (19, 4, 1, 59000);
GO
INSERT INTO order_items VALUES (20, 1, 2, 129000);
GO
INSERT INTO order_items VALUES (21, 3, 2, 389000);
GO
INSERT INTO order_items VALUES (22, 3, 3, 389000);
GO
INSERT INTO order_items VALUES (22, 9, 3, 329000);
GO
INSERT INTO order_items VALUES (23, 7, 2, 139000);
GO
INSERT INTO order_items VALUES (23, 10, 1, 89000);
GO
INSERT INTO order_items VALUES (23, 9, 2, 329000);
GO
INSERT INTO order_items VALUES (24, 4, 2, 59000);
GO
INSERT INTO order_items VALUES (25, 2, 1, 45000);
GO
INSERT INTO order_items VALUES (26, 10, 1, 89000);
GO
INSERT INTO order_items VALUES (26, 1, 1, 129000);
GO
INSERT INTO order_items VALUES (27, 6, 2, 79000);
GO
INSERT INTO order_items VALUES (27, 10, 1, 89000);
GO
INSERT INTO order_items VALUES (28, 5, 1, 35000);
GO
INSERT INTO order_items VALUES (28, 2, 1, 45000);
GO
INSERT INTO order_items VALUES (29, 3, 1, 389000);
GO
INSERT INTO order_items VALUES (29, 9, 1, 329000);
GO
INSERT INTO order_items VALUES (30, 1, 3, 129000);
GO
INSERT INTO order_items VALUES (30, 9, 1, 329000);
GO
INSERT INTO order_items VALUES (30, 5, 3, 35000);
GO
INSERT INTO order_items VALUES (31, 4, 3, 59000);
GO
INSERT INTO order_items VALUES (31, 9, 3, 329000);
GO
INSERT INTO order_items VALUES (32, 4, 2, 59000);
GO
INSERT INTO order_items VALUES (33, 6, 1, 79000);
GO
INSERT INTO order_items VALUES (33, 1, 2, 129000);
GO
INSERT INTO order_items VALUES (34, 6, 2, 79000);
GO
INSERT INTO order_items VALUES (34, 8, 1, 99000);
GO
INSERT INTO order_items VALUES (34, 10, 1, 89000);
GO
INSERT INTO order_items VALUES (35, 4, 3, 59000);
GO
INSERT INTO order_items VALUES (35, 8, 3, 99000);
GO
INSERT INTO order_items VALUES (36, 2, 3, 45000);
GO
INSERT INTO order_items VALUES (36, 10, 1, 89000);
GO
INSERT INTO order_items VALUES (36, 7, 2, 139000);
GO
INSERT INTO order_items VALUES (37, 2, 2, 45000);
GO
INSERT INTO order_items VALUES (37, 7, 2, 139000);
GO
INSERT INTO order_items VALUES (38, 3, 1, 389000);
GO
INSERT INTO order_items VALUES (39, 10, 3, 89000);
GO
INSERT INTO order_items VALUES (40, 9, 1, 329000);
GO
INSERT INTO order_items VALUES (40, 3, 3, 389000);
GO
INSERT INTO order_items VALUES (40, 1, 3, 129000);
GO
CREATE VIEW v_order_summary AS
SELECT o.id AS order_id, c.name AS customer, o.ordered_at, o.status,
       SUM(i.qty * i.unit_price) AS amount
  FROM orders o JOIN customers c ON c.id = o.customer_id
  JOIN order_items i ON i.order_id = o.id
 GROUP BY o.id, c.name, o.ordered_at, o.status;
